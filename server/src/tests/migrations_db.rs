use super::*;

// ---- R5-01: コンテンツメタデータと検索・絞り込み ----

#[test]
fn test_content_query_parser_defaults_and_bounds() {
    let empty = ContentQuery {
        q: None,
        tag: None,
        content_type: None,
        limit: None,
        offset: None,
        favorite_only: None,
    };
    assert_eq!(
        parse_content_query(&empty),
        ContentFilter {
            q: None,
            tag: None,
            content_type: None,
            limit: DEFAULT_CONTENT_LIMIT,
            offset: 0,
            favorite_only: false,
        }
    );

    let make = |limit: &str, offset: &str| ContentQuery {
        q: None,
        tag: None,
        content_type: None,
        limit: Some(limit.to_string()),
        offset: Some(offset.to_string()),
        favorite_only: None,
    };
    for limit in ["1", "100"] {
        assert_eq!(
            parse_content_query(&make(limit, "7")).limit,
            limit.parse::<i64>().unwrap()
        );
    }
    // 範囲外は 400 にせず既定 50 へフォールバックする（安全側）。
    for limit in ["0", "101", "-1", "abc", ""] {
        assert_eq!(
            parse_content_query(&make(limit, "0")).limit,
            DEFAULT_CONTENT_LIMIT,
            "limit={limit:?}"
        );
    }
    assert_eq!(MAX_CONTENT_LIMIT, 100);
    for offset in ["-1", "abc", ""] {
        assert_eq!(
            parse_content_query(&make("50", offset)).offset,
            0,
            "offset={offset:?}"
        );
    }
    assert_eq!(parse_content_query(&make("50", "9")).offset, 9);

    let filled = ContentQuery {
        q: Some("  cat  ".to_string()),
        tag: Some(" fantasy ".to_string()),
        content_type: Some("Novel".to_string()),
        limit: Some("2".to_string()),
        offset: Some("1".to_string()),
        favorite_only: None,
    };
    let parsed = parse_content_query(&filled);
    assert_eq!(parsed.q.as_deref(), Some("cat"));
    assert_eq!(parsed.tag.as_deref(), Some("fantasy"));
    assert_eq!(parsed.content_type.as_deref(), Some("Novel"));
}

#[test]
fn test_parse_pagination_defaults_and_bounds() {
    // 未指定は安全側の既定値（limit=50 / offset=0）。
    assert_eq!(parse_pagination(None, None), (DEFAULT_CONTENT_LIMIT, 0));

    // 有効境界（1..=100 / offset>=0）はそのまま通す。
    assert_eq!(parse_pagination(Some("1"), Some("7")), (1, 7));
    assert_eq!(parse_pagination(Some("100"), Some("0")), (100, 0));

    // 範囲外・非数値の limit は 400 にせず既定 50 へフォールバックする。
    for limit in ["0", "101", "-1", "abc", ""] {
        assert_eq!(
            parse_pagination(Some(limit), Some("0")),
            (DEFAULT_CONTENT_LIMIT, 0),
            "limit={limit:?}"
        );
    }

    // 負・非数値の offset は 0 とする。
    for offset in ["-1", "abc", ""] {
        assert_eq!(
            parse_pagination(Some("50"), Some(offset)),
            (DEFAULT_CONTENT_LIMIT, 0),
            "offset={offset:?}"
        );
    }
}

#[test]
fn test_parse_pagination_trims_and_matches_content_query() {
    // 前後の空白は trim してから解析する。
    assert_eq!(parse_pagination(Some(" 2 "), Some(" 3 ")), (2, 3));

    // parse_content_query が共通ヘルパへ委譲していることを確認する。
    let limit = Some(" 2 ");
    let offset = Some(" 3 ");
    let query = ContentQuery {
        q: None,
        tag: None,
        content_type: None,
        limit: limit.map(str::to_string),
        offset: offset.map(str::to_string),
        favorite_only: None,
    };
    let filter = parse_content_query(&query);
    assert_eq!(
        (filter.limit, filter.offset),
        parse_pagination(limit, offset)
    );
}

#[test]
fn test_content_metadata_validation_bounds() {
    let tags = vec!["tag".to_string()];
    assert!(validate_content_metadata("", "", &[]).is_ok());
    assert!(validate_content_metadata(&"a".repeat(MAX_CONTENT_TITLE_BYTES), "", &tags).is_ok());
    assert!(
        validate_content_metadata(&"a".repeat(MAX_CONTENT_TITLE_BYTES + 1), "", &tags).is_err()
    );
    assert!(
        validate_content_metadata("", &"a".repeat(MAX_CONTENT_DESCRIPTION_BYTES), &tags).is_ok()
    );
    assert!(
        validate_content_metadata("", &"a".repeat(MAX_CONTENT_DESCRIPTION_BYTES + 1), &tags)
            .is_err()
    );

    let max_tags: Vec<String> = (0..MAX_CONTENT_TAGS).map(|i| format!("t{i}")).collect();
    assert!(validate_content_metadata("", "", &max_tags).is_ok());
    let too_many: Vec<String> = (0..MAX_CONTENT_TAGS + 1).map(|i| format!("t{i}")).collect();
    assert!(validate_content_metadata("", "", &too_many).is_err());

    let max_tag = vec!["a".repeat(MAX_CONTENT_TAG_BYTES)];
    assert!(validate_content_metadata("", "", &max_tag).is_ok());
    let long_tag = vec!["a".repeat(MAX_CONTENT_TAG_BYTES + 1)];
    assert!(validate_content_metadata("", "", &long_tag).is_err());
    // 複数バイト文字は文字数ではなくバイト数で検査される。
    let multibyte = "あ".repeat(MAX_CONTENT_TAG_BYTES / 3 + 1);
    assert!(validate_content_metadata("", "", &[multibyte]).is_err());

    assert_eq!(
        parse_tags_field(" cat , fantasy ,, "),
        vec!["cat".to_string(), "fantasy".to_string()]
    );
    assert!(parse_tags_field("").is_empty());
}

#[test]
fn test_like_escaping_keeps_wildcards_literal() {
    assert_eq!(escape_like("plain"), "plain");
    assert_eq!(escape_like("100%_cat\\x"), "100\\%\\_cat\\\\x");
}

/// 実リポジトリの migration セット（001〜014）が新しい厳密検証を通過し、
/// 適用と検証の双方が成功することの回帰テスト。
#[tokio::test]
async fn test_migration_set_applies_and_verifies_cleanly() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();

    crate::migration::run_migrations(&db).await.unwrap();
    crate::migration::verify_migrations(&db).await.unwrap();

    let mut rows = db
        .query("SELECT version FROM _migrations ORDER BY version", ())
        .await
        .unwrap();
    let mut versions = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let version: String = row.get(0).unwrap();
        versions.push(version);
    }
    assert!(!versions.is_empty(), "migrations must have been applied");
    assert_eq!(versions[0], "001");
    for (index, version) in versions.iter().enumerate() {
        assert_eq!(
            version.parse::<u32>().unwrap(),
            index as u32 + 1,
            "applied versions must be contiguous: {versions:?}"
        );
    }
}

/// 文字列リテラル内の `;` と `--` が文分割されず、値として保持されること。
#[tokio::test]
async fn test_migration_splitter_keeps_semicolons_and_dashes_in_literals() {
    let sql = "CREATE TABLE literal_t (id INTEGER PRIMARY KEY, note TEXT);\n\
               INSERT INTO literal_t (id, note) \
               VALUES (1, 'a; b -- not a comment');";
    let statements = crate::migration::split_statements(sql);
    assert_eq!(statements.len(), 2, "statements: {statements:?}");
    assert!(statements[1].contains("'a; b -- not a comment'"));

    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    for statement in &statements {
        db.execute(statement.as_str(), ()).await.unwrap();
    }

    let mut rows = db
        .query("SELECT note FROM literal_t WHERE id = 1", ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let note: String = row.get(0).unwrap();
    assert_eq!(note, "a; b -- not a comment");
}

/// 行コメント内の `;` が文分割されないこと。
#[test]
fn test_migration_splitter_ignores_semicolons_in_line_comments() {
    let sql = "-- note; with a semicolon\n\
               CREATE TABLE comment_t (id INTEGER); -- trailing; comment\n\
               INSERT INTO comment_t (id) VALUES (1);";
    let statements = crate::migration::split_statements(sql);
    assert_eq!(statements.len(), 2);
    assert_eq!(
        statements[0].as_str(),
        "CREATE TABLE comment_t (id INTEGER)"
    );
    assert_eq!(
        statements[1].as_str(),
        "INSERT INTO comment_t (id) VALUES (1)"
    );
}

/// migration 014 の実ファイルを読み込む（006 はチェックサム保護のため変更しない）。
fn migration_014_sql() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("migrations")
        .join("014_refresh_tokens_expires_at_text.sql");
    std::fs::read_to_string(path).expect("migration 014 must exist in server/migrations")
}

/// 006 相当の旧 refresh_tokens DDL。実 migration 006 は checksum 保護のため編集しない。
const MIGRATION_014_OLD_REFRESH_TOKENS_DDL: &str = "CREATE TABLE IF NOT EXISTS refresh_tokens (\
     token_hash TEXT PRIMARY KEY, \
     sub TEXT NOT NULL, \
     family_id TEXT NOT NULL, \
     expires_at DATETIME NOT NULL, \
     used_at DATETIME, \
     created_at DATETIME DEFAULT CURRENT_TIMESTAMP\
     );";

/// 001〜013 を合成（006 は旧 refresh_tokens）+ 実 014 の一時 migration セットを作る。
fn migration_014_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("openillustration_migration_014_{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for version in 1..=13 {
        let sql = if version == 6 {
            MIGRATION_014_OLD_REFRESH_TOKENS_DDL.to_owned()
        } else {
            format!("CREATE TABLE synthetic_{version} (id INTEGER PRIMARY KEY);")
        };
        std::fs::write(dir.join(format!("{version:03}_migration.sql")), sql).unwrap();
    }
    std::fs::write(
        dir.join("014_refresh_tokens_expires_at_text.sql"),
        migration_014_sql(),
    )
    .unwrap();
    dir
}

/// 実 migration セット適用後に expires_at が TEXT と宣言されること（014 の型修正）。
#[tokio::test]
async fn test_migration_014_declares_expires_at_as_text() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    crate::migration::run_migrations(&db).await.unwrap();

    for (column, expected) in [
        ("expires_at", "TEXT"),
        ("used_at", "DATETIME"),
        ("created_at", "DATETIME"),
    ] {
        let mut rows = db
            .query(
                "SELECT type FROM pragma_table_info('refresh_tokens') WHERE name = ?",
                [column],
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        let declared: String = row.get(0).unwrap();
        assert_eq!(declared, expected, "unexpected declared type for {column}");
    }

    let mut rows = db
        .query("SELECT COUNT(*) FROM _migrations WHERE version = '014'", ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let applied: i64 = row.get(0).unwrap();
    assert_eq!(applied, 1, "migration 014 must be recorded as applied");
}

/// 006 相当の DB に保存した小数秒付き RFC3339 が 014 の再作成後も保持されること。
#[tokio::test]
async fn test_migration_014_preserves_rfc3339_expires_at() {
    let dir = migration_014_temp_dir("preserve");
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();

    let original = "2026-12-01T00:00:00.123456789+00:00";
    db.execute(MIGRATION_014_OLD_REFRESH_TOKENS_DDL, ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at) \
         VALUES ('hash', 'sub', 'family', ?)",
        [original],
    )
    .await
    .unwrap();

    crate::migration::run_migrations_from(&db, &dir)
        .await
        .unwrap();

    let mut rows = db
        .query(
            "SELECT expires_at FROM refresh_tokens WHERE token_hash = 'hash'",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let stored: String = row.get(0).unwrap();
    assert_eq!(
        stored, original,
        "RFC3339 value must survive the table rebuild"
    );
    chrono::DateTime::parse_from_rfc3339(&stored)
        .unwrap_or_else(|e| panic!("preserved expires_at must be RFC3339: {stored}: {e}"));

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' \
             AND name IN ('idx_refresh_tokens_family', 'idx_refresh_tokens_sub')",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let indexes: i64 = row.get(0).unwrap();
    assert_eq!(indexes, 2, "both refresh_tokens indexes must be recreated");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 014 を書き換えると checksum mismatch で検出されること（実ファイルは変更しない）。
#[tokio::test]
async fn test_migration_014_rewrite_detects_checksum_mismatch() {
    let dir = migration_014_temp_dir("checksum");
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    crate::migration::run_migrations_from(&db, &dir)
        .await
        .unwrap();
    crate::migration::verify_migrations_from(&db, &dir)
        .await
        .unwrap();

    let mut rewritten = migration_014_sql();
    rewritten.push_str("\n-- rewritten for checksum drift test\n");
    std::fs::write(
        dir.join("014_refresh_tokens_expires_at_text.sql"),
        rewritten,
    )
    .unwrap();

    let err = crate::migration::verify_migrations_from(&db, &dir)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Migration 014 checksum mismatch"),
        "rewritten 014 must be detected: {err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 本番起動と同じ順序（FK 有効化 → migration）でローカル DB を組み立て、
/// 参照先不存在の INSERT が拒否されることと既存の正常系が壊れないことを検証する。
#[tokio::test]
async fn test_foreign_keys_enabled_and_enforced_on_local_db() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();

    // 本番 run() と同じヘルパを migration 前に呼ぶ。
    crate::enable_foreign_keys(&db).await.unwrap();

    // PRAGMA foreign_keys が実際に 1 になっていること。
    {
        let mut rows = db.query("PRAGMA foreign_keys", ()).await.unwrap();
        let row = rows.next().await.unwrap().unwrap();
        let enabled: i64 = row.get(0).unwrap();
        assert_eq!(
            enabled, 1,
            "foreign_keys must be ON after enable_foreign_keys"
        );
    }

    init_schema(&db).await;

    // 既存の users / contents / favorites 正常系が壊れないこと。
    db.execute("INSERT INTO users (user_hash) VALUES ('fk_user')", ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO contents (cid, checksum, owner_hash) \
         VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111F', 'sum', 'fk_user')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO favorites (user_hash, cid) \
         VALUES ('fk_user', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111F')",
        (),
    )
    .await
    .unwrap();

    // 参照先が存在しない INSERT は FK により拒否される。
    assert!(
        db.execute(
            "INSERT INTO favorites (user_hash, cid) \
             VALUES ('missing_user', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111F')",
            (),
        )
        .await
        .is_err(),
        "favorites INSERT with a missing user must be rejected by FK"
    );
    assert!(
        db.execute(
            "INSERT INTO contents (cid, checksum, owner_hash) \
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A112F', 'sum', 'missing_user')",
            (),
        )
        .await
        .is_err(),
        "contents INSERT with a missing owner must be rejected by FK"
    );

    // ON DELETE CASCADE（012_favorites）が本番と同じ FK 有効化で効くこと。
    // CASCADE が無効なら参照中の contents 削除自体が FK 違反で失敗する。
    db.execute(
        "DELETE FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111F'",
        (),
    )
    .await
    .unwrap();
    {
        let mut rows = db
            .query(
                "SELECT COUNT(*) FROM favorites WHERE user_hash = 'fk_user'",
                (),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        let count: i64 = row.get(0).unwrap();
        assert_eq!(count, 0, "favorites must be removed by ON DELETE CASCADE");
    }

    // 正常系の行は残っており、孤立行は検出されないこと。
    let violations = crate::find_foreign_key_violations(&db).await.unwrap();
    assert!(
        violations.is_empty(),
        "clean DB must have no FK violations: {violations:?}"
    );
}

/// FK 無効な既存 DB に孤立行がある場合に `foreign_key_check` が検出できることを検証する。
/// 本番相当（mock 無効）では検出結果を fail-closed で起動拒否へ使い、
/// 開発（mock 有効）では起動を止めず warn のみとする（ADR-0010）。
#[tokio::test]
async fn test_foreign_key_check_detects_orphan_rows() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db).await;

    // この :memory: 接続では FK は既定で無効（init_schema は migration のみで
    // PRAGMA を実行しない）。孤立行を作るため明示的に OFF を指定する。
    // 接続はテスト専用なので他テストへ波及しない。
    db.execute("PRAGMA foreign_keys = OFF", ()).await.unwrap();
    db.execute(
        "INSERT INTO favorites (user_hash, cid) VALUES ('orphan_user', 'orphan_cid')",
        (),
    )
    .await
    .unwrap();

    let violations = crate::find_foreign_key_violations(&db).await.unwrap();
    assert!(
        violations.iter().any(|value| value.contains("favorites")),
        "orphan favorites row must be reported: {violations:?}"
    );
}

// --- 起動時 FK fail-closed の純粋判定（ADR-0010） --------------------------

#[test]
fn test_foreign_key_startup_error_mock_always_none() {
    let violations = vec!["favorites(rowid=Some(1)) -> users".to_string()];
    // mock 有効なら孤立行・検査失敗にかかわらず常に None（warn のみ、起動は止めない）。
    assert!(crate::foreign_key_startup_error(true, &violations, false).is_none());
    assert!(crate::foreign_key_startup_error(true, &violations, true).is_none());
    assert!(crate::foreign_key_startup_error(true, &[], true).is_none());
    assert!(crate::foreign_key_startup_error(true, &[], false).is_none());
}

#[test]
fn test_foreign_key_startup_error_production_violations_are_fatal() {
    let violations = vec![
        "favorites(rowid=Some(7)) -> users".to_string(),
        "contents(rowid=Some(9)) -> users".to_string(),
    ];
    let message = crate::foreign_key_startup_error(false, &violations, false)
        .expect("本番相当では孤立行で起動を拒否する");
    assert!(message.contains('2'), "件数を含むこと: {message}");
    assert!(message.contains("favorites"), "table を含むこと: {message}");
    assert!(
        message.contains("rowid=Some(7)"),
        "rowid を含むこと: {message}"
    );
    assert!(message.contains("users"), "parent を含むこと: {message}");
    // 構造体のデバッグ表現や設定値は含めない（件数と table/rowid/parent のみ）。
    assert!(
        !message.contains("violations="),
        "内部表現を出さない: {message}"
    );
}

#[test]
fn test_foreign_key_startup_error_check_failure_is_fatal_in_production() {
    let message = crate::foreign_key_startup_error(false, &[], true)
        .expect("本番相当では検査失敗でも起動を拒否する");
    assert!(
        message.contains("foreign key check"),
        "固定文言であること: {message}"
    );
    assert!(
        !message.contains("failed to run"),
        "検査エラーの本文（設定値を含む可能性）はエコーしない: {message}"
    );
}

#[test]
fn test_foreign_key_startup_error_clean_production_is_none() {
    assert!(crate::foreign_key_startup_error(false, &[], false).is_none());
}

/// 既存ヘルパが組み立てるアプリの users / contents が参照整合性を保ち、
/// favorites の正常系が壊れないことを回帰検証する（全体テスト非破壊）。
#[tokio::test]
async fn test_existing_setup_app_with_db_rows_are_fk_clean() {
    let (_app, db) = setup_app_with_db().await;

    let violations = crate::find_foreign_key_violations(&db).await.unwrap();
    assert!(
        violations.is_empty(),
        "setup_app_with_db must not create orphan rows: {violations:?}"
    );

    // 既存ヘルパが挿入した test_user / content へのお気に入り登録は成功する。
    db.execute(
        "INSERT INTO favorites (user_hash, cid) \
         VALUES ('test_user', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g')",
        (),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn test_migration_011_existing_rows_read_as_empty_metadata() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    // 011 適用前（001 直後）の contents を再現し、既存行を挿入する。
    db.execute(
        "CREATE TABLE contents (
            cid TEXT PRIMARY KEY,
            type TEXT CHECK(type IN ('Illustration', 'Novel')),
            owner_hash TEXT,
            checksum TEXT NOT NULL,
            status TEXT CHECK(status IN ('Approved', 'Reported', 'Rejected')) DEFAULT 'Approved',
            price INTEGER DEFAULT 0,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        )",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, checksum) VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111R', 'Novel', 'legacy_sum')",
        (),
    )
    .await
    .unwrap();

    crate::migration::run_migrations(&db).await.unwrap();

    let mut rows = db
        .query(
            "SELECT title, description, tags FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111R'",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let title: String = row.get(0).unwrap();
    let description: String = row.get(1).unwrap();
    let tags: String = row.get(2).unwrap();
    assert_eq!(title, "");
    assert_eq!(description, "");
    assert_eq!(tags, "");
    assert!(parse_tags_field(&tags).is_empty());
}
