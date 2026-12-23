use super::*;

// ---------------------------------------------------------------------------
// R5-04: GET /me/export（データのエクスポートのみ。削除権は対象外）
// ---------------------------------------------------------------------------

/// `alice`（データ主体）と `bob`（他ユーザー）の両方に全表のデータを投入したアプリ。
async fn setup_me_export_app() -> Router {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    let seed = [
        "INSERT INTO users (user_hash, public_key_der, is_banned) VALUES ('alice', X'0102', 0)",
        "INSERT INTO users (user_hash, public_key_der, is_banned) VALUES ('bob', X'0304', 0)",
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, price, created_at, title, description, tags)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114', 'Illustration', 'alice', 'checksum-alice', 'Approved', 100,
                     '2026-01-01T00:00:00Z', 'alice title', 'alice desc', 'art,alice')",
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, price, created_at, title, description, tags)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119', 'Novel', 'bob', 'checksum-bob', 'Approved', 200,
                     '2026-01-02T00:00:00Z', 'bob title', 'bob desc', 'novel,bob')",
        "INSERT INTO favorites (user_hash, cid) VALUES ('alice', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114')",
        "INSERT INTO favorites (user_hash, cid) VALUES ('bob', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119')",
        "INSERT INTO transactions (tx_id, cid, sender_hash, receiver_hash, amount, tx_hash)
             VALUES (1, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114', 'alice', 'bob', 500, 'tx-alice-to-bob')",
        "INSERT INTO transactions (tx_id, cid, sender_hash, receiver_hash, amount, tx_hash)
             VALUES (2, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119', 'bob', 'alice', 700, 'tx-bob-to-alice')",
        "INSERT INTO transactions (tx_id, cid, sender_hash, receiver_hash, amount, tx_hash)
             VALUES (3, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119', 'bob', 'bob', 900, 'tx-bob-only')",
        "INSERT INTO signatures (signature_id, target_id, signer_hash, signature_blob, algorithm)
             VALUES (1, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114', 'alice', X'aa', 'RSASSA-PKCS1-v1_5')",
        "INSERT INTO signatures (signature_id, target_id, signer_hash, signature_blob, algorithm)
             VALUES (2, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119', 'bob', X'bb', 'RSASSA-PKCS1-v1_5')",
        "INSERT INTO content_audit_log (log_id, cid, old_status, new_status, changed_by, reason, entry_hash)
             VALUES (1, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114', NULL, 'Approved', 'alice', 'alice secret reason', 'hash-a1')",
        "INSERT INTO content_audit_log (log_id, cid, old_status, new_status, changed_by, reason, entry_hash)
             VALUES (2, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119', NULL, 'Approved', 'bob', 'bob secret reason', 'hash-b1')",
        "INSERT INTO reports (report_id, target_cid, reason)
             VALUES (1, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114', 'alice private report reason')",
        "INSERT INTO reports (report_id, target_cid, reason)
             VALUES (2, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119', 'bob private report reason')",
        "INSERT INTO votes (vote_id, report_id, voter_hash, vote_result)
             VALUES (1, 1, 'alice', 'Approve')",
        "INSERT INTO votes (vote_id, report_id, voter_hash, vote_result)
             VALUES (2, 1, 'bob', 'Reject')",
        "INSERT INTO votes (vote_id, report_id, voter_hash, vote_result)
             VALUES (3, 2, 'bob', 'Approve')",
        "INSERT INTO payment_orders (order_id, ppid, chain_id, wallet_address, recipient_address,
                                     amount_wei, status, expires_at)
             VALUES ('order-alice', 'alice', 1, '0xAAA', '0xRECIPIENT', '1000000000000000000',
                     'PENDING', '2027-01-01T00:00:00.000Z')",
        "INSERT INTO payment_orders (order_id, ppid, chain_id, wallet_address, recipient_address,
                                     amount_wei, status, expires_at)
             VALUES ('order-bob', 'bob', 1, '0xBBB', '0xRECIPIENT', '2000000000000000000',
                     'PENDING', '2027-01-02T00:00:00.000Z')",
        "INSERT INTO governance_audit_log (log_id, action, target, actor_hash, reason, details)
             VALUES (1, 'BAN', 'alice', 'operator', 'alice ban reason', 'alice ban details')",
        "INSERT INTO governance_audit_log (log_id, action, target, actor_hash, reason, details)
             VALUES (2, 'BAN', 'bob', 'operator', 'bob ban reason', 'bob ban details')",
        "INSERT INTO governance_audit_log (log_id, action, target, actor_hash, reason, details)
             VALUES (3, 'UNPIN', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114', 'alice', 'self reason', NULL)",
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
             VALUES ('hash-alice-secret', 'alice', 'family-alice-secret', '2027-01-01T00:00:00Z')",
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
             VALUES ('hash-bob-secret', 'bob', 'family-bob-secret', '2027-01-02T00:00:00Z')",
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('alice', 1000)",
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('bob', 2000)",
    ];
    for sql in seed {
        db.execute(sql, ()).await.unwrap();
    }

    let shared_state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: true,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    build_router(shared_state)
}

/// `GET /me/export` を送信する。`sub = None` は Authorization ヘッダ無し。
async fn me_export_request(app: &Router, sub: Option<&str>) -> Response {
    let mut builder = Request::get("/me/export");
    if let Some(sub) = sub {
        // DB正本の revoked_subs には alice=1000/bob=2000 がシードされているため、
        // それより未来の iat を付与して「失効前のセッション」として扱わせる。
        // 失効判定は DB を正本とするため、JWT だけを操作すれば他テストへ波及しない。
        let claims = Claims {
            sub: sub.to_string(),
            exp: 10000000000,
            sid: None,
            iat: Some(10_000_000),
        };
        let token = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(TEST_JWT_SECRET.as_ref()).unwrap(),
        )
        .unwrap();
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    app.clone()
        .oneshot(with_peer(
            builder.body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap()
}

/// 200 応答を JSON として読み出す。
async fn me_export_body(app: &Router, sub: &str) -> serde_json::Value {
    let response = me_export_request(app, Some(sub)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// R5-04: 2 ユーザーを用意し、自分のデータのみ返る（他ユーザー非漏えい）ことを検証する。
#[tokio::test]
async fn me_export_returns_only_own_data() {
    let app = setup_me_export_app().await;
    let export = me_export_body(&app, "alice").await;

    assert_eq!(export["version"], 1);
    assert_eq!(export["sub"], "alice");
    assert!(
        chrono::DateTime::parse_from_rfc3339(export["generated_at"].as_str().unwrap()).is_ok(),
        "generated_at must be RFC3339"
    );

    assert_eq!(export["users"].as_array().unwrap().len(), 1);
    assert_eq!(export["users"][0]["user_hash"], "alice");
    assert_eq!(export["contents"].as_array().unwrap().len(), 1);
    assert_eq!(
        export["contents"][0]["cid"],
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114"
    );
    assert_eq!(export["favorites"].as_array().unwrap().len(), 1);
    assert_eq!(
        export["favorites"][0]["cid"],
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114"
    );
    // alice は sender / receiver のどちらかで 2 件だけ（bob 同士の tx は含まない）。
    assert_eq!(export["transactions"].as_array().unwrap().len(), 2);
    assert_eq!(export["signatures"].as_array().unwrap().len(), 1);
    assert_eq!(export["signatures"][0]["signer_hash"], "alice");
    assert_eq!(export["content_audit_log"].as_array().unwrap().len(), 1);
    assert_eq!(export["reports"].as_array().unwrap().len(), 1);
    assert_eq!(export["votes"].as_array().unwrap().len(), 1);
    assert_eq!(export["votes"][0]["voter_hash"], "alice");
    assert_eq!(export["payment_orders"].as_array().unwrap().len(), 1);
    assert_eq!(export["payment_orders"][0]["ppid"], "alice");
    // target = alice と actor_hash = alice の 2 件（bob 宛だけの行は含まない）。
    assert_eq!(export["governance_audit_log"].as_array().unwrap().len(), 2);
    assert_eq!(export["refresh_tokens"].as_array().unwrap().len(), 1);
    assert_eq!(export["refresh_tokens"][0]["sub"], "alice");
    assert_eq!(export["revoked_subs"].as_array().unwrap().len(), 1);
    assert_eq!(export["revoked_subs"][0]["sub"], "alice");

    // 取引の cid には相手側コンテンツの CID が入り得る（alice が受取側の tx2）。
    // それは仕様どおり本人の取引行なので、コンテンツ行としての漏えいは別途検査する。
    assert!(
        export["contents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["cid"] != "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119")
    );
    let raw = export.to_string();
    for marker in [
        "checksum-bob",
        "bob title",
        "tx-bob-only",
        "order-bob",
        "hash-bob-secret",
        "family-bob-secret",
    ] {
        assert!(!raw.contains(marker), "bob-only data leaked: {marker}");
    }

    // 対称性: bob のエクスポートにも alice 専用のデータは混入しない。
    let bob = me_export_body(&app, "bob").await;
    assert_eq!(bob["sub"], "bob");
    assert_eq!(bob["users"][0]["user_hash"], "bob");
    assert_eq!(
        bob["contents"][0]["cid"],
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1119"
    );
    // bob は sender / receiver 双方の条件に一致する 3 件すべてを受け取る。
    assert_eq!(bob["transactions"].as_array().unwrap().len(), 3);
    assert_eq!(bob["signatures"][0]["signer_hash"], "bob");
    assert_eq!(bob["reports"].as_array().unwrap().len(), 1);
    assert_eq!(bob["votes"].as_array().unwrap().len(), 2);
    assert_eq!(bob["payment_orders"][0]["ppid"], "bob");
    assert_eq!(bob["governance_audit_log"].as_array().unwrap().len(), 1);
    assert_eq!(bob["refresh_tokens"][0]["sub"], "bob");
    assert_eq!(bob["revoked_subs"][0]["sub"], "bob");

    assert!(
        bob["contents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["cid"] != "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1114")
    );
    let bob_raw = bob.to_string();
    for marker in [
        "checksum-alice",
        "alice title",
        "order-alice",
        "hash-alice-secret",
        "family-alice-secret",
    ] {
        assert!(
            !bob_raw.contains(marker),
            "alice-only data leaked: {marker}"
        );
    }

    // 回帰: GET /transactions は claims.sub でスコープし、本人が sender / receiver
    // である行だけを返す（bob 同士の tx-bob-only は漏えいしない）。
    let alice_claims = Claims {
        sub: "alice".to_string(),
        exp: 10000000000,
        sid: None,
        iat: Some(10_000_000),
    };
    let alice_token = encode(
        &Header::default(),
        &alice_claims,
        &EncodingKey::from_secret(TEST_JWT_SECRET.as_ref()).unwrap(),
    )
    .unwrap();
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/transactions")
                .header("authorization", format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(rows.len(), 2, "alice は本人が絡む2件のみ見える");
    assert!(
        rows.iter()
            .all(|row| row["sender_hash"] == "alice" || row["receiver_hash"] == "alice"),
        "他ユーザー間の取引が返ってはならない"
    );
    assert!(
        rows.iter().all(|row| row["tx_hash"] != "tx-bob-only"),
        "bob 同士の取引は漏えいしない"
    );
}

/// R5-04: データが無いユーザーでは 12 配列すべてが空になる。
#[tokio::test]
async fn me_export_empty_user_has_empty_arrays() {
    // setup_app は test_user / QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g のみを投入する。別 sub には行が無い。
    let app = setup_app().await;
    let export = me_export_body(&app, "empty_user").await;

    assert_eq!(export["version"], 1);
    assert_eq!(export["sub"], "empty_user");
    for key in [
        "users",
        "contents",
        "favorites",
        "transactions",
        "signatures",
        "content_audit_log",
        "reports",
        "votes",
        "payment_orders",
        "governance_audit_log",
        "refresh_tokens",
        "revoked_subs",
    ] {
        assert_eq!(
            export[key].as_array().unwrap().len(),
            0,
            "{key} must be empty for a user with no data"
        );
    }
}

/// R5-04: token_hash / sid / family_id 等が JSON に含まれない。
#[tokio::test]
async fn me_export_excludes_sensitive_fields() {
    let app = setup_me_export_app().await;
    let export = me_export_body(&app, "alice").await;
    let raw = export.to_string();

    for forbidden in [
        "token_hash",
        "family_id",
        "\"sid\"",
        "revoked_sessions",
        "xprv",
        "PINATA_JWT",
        "private_key",
        "signing_key",
    ] {
        assert!(
            !raw.contains(forbidden),
            "export must not contain sensitive field: {forbidden}"
        );
    }

    // refresh_tokens 行は sub / expires_at / used_at / created_at の 4 項目のみ。
    let refresh = export["refresh_tokens"][0].as_object().unwrap();
    let keys: std::collections::BTreeSet<&str> = refresh.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        std::collections::BTreeSet::from(["sub", "expires_at", "used_at", "created_at"])
    );
}

/// R5-04: reason / details が common::mask_reason の既定（マスク）で返る。
#[tokio::test]
async fn me_export_masks_reason_and_details() {
    let app = setup_me_export_app().await;
    let export = me_export_body(&app, "alice").await;
    let raw = export.to_string();

    let audit_reason = export["content_audit_log"][0]["reason"].as_str().unwrap();
    assert_eq!(
        audit_reason,
        format!("[redacted:{} bytes]", "alice secret reason".len())
    );
    let report_reason = export["reports"][0]["reason"].as_str().unwrap();
    assert_eq!(
        report_reason,
        format!("[redacted:{} bytes]", "alice private report reason".len())
    );

    let governance = export["governance_audit_log"].as_array().unwrap();
    let ban = governance
        .iter()
        .find(|row| row["log_id"] == 1)
        .expect("BAN row targeting alice");
    assert_eq!(
        ban["reason"],
        format!("[redacted:{} bytes]", "alice ban reason".len())
    );
    assert_eq!(
        ban["details"],
        format!("[redacted:{} bytes]", "alice ban details".len())
    );

    for secret in [
        "alice secret reason",
        "alice private report reason",
        "alice ban reason",
        "alice ban details",
        "bob secret reason",
        "bob private report reason",
        "bob ban reason",
        "bob ban details",
    ] {
        assert!(!raw.contains(secret), "raw reason leaked: {secret}");
    }
}

/// R5-04: 未認証は 401。
#[tokio::test]
async fn me_export_requires_auth() {
    let app = setup_me_export_app().await;

    let response = me_export_request(&app, None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let req = Request::get("/me/export")
        .header("authorization", "Bearer invalid.token.value")
        .body(Body::empty())
        .unwrap();
    let response = app
        .clone()
        .oneshot(with_peer(req, test_ipv6_peer()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// R5-04: Content-Disposition / Cache-Control ヘッダを検証する。
#[tokio::test]
async fn me_export_headers() {
    let app = setup_me_export_app().await;
    let response = me_export_request(&app, Some("alice")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-disposition"],
        "attachment; filename=\"openillustration-export.json\""
    );
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
}

/// BAN 期限: /me/export の users 行に ban_until が含まれる。
#[tokio::test]
async fn me_export_includes_ban_until() {
    let (app, db) = setup_app_with_db().await;
    let stored = "2027-01-02 03:04:05";
    db.execute(
        "UPDATE users SET is_banned = TRUE, ban_until = ? WHERE user_hash = 'test_user'",
        [stored.to_string()],
    )
    .await
    .unwrap();

    let export = me_export_body(&app, "test_user").await;
    let users = export["users"].as_array().unwrap();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0]["user_hash"], "test_user");
    assert_eq!(users[0]["is_banned"], true);
    assert_eq!(
        users[0]["ban_until"], stored,
        "ban_until は SQLite datetime() 形式の文字列でエクスポートされる"
    );
}

/// 一時 SQLite ファイル（ドロップ時に削除）。別接続からの書き込みを伴う
/// スナップショット検証テストで、エクスポート用と書き込み用の
/// 2 つの Connection を同じ DB に向けるために使う。
struct TempDbPath(std::path::PathBuf);

impl Drop for TempDbPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        for suffix in ["-journal", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

/// 12 表の読み取りが単一の読み取りトランザクション内で行われることを検証する。
/// `collect_export_snapshot` の `debug_assert!(!db.is_autocommit())` が
/// `me_export` 経由で発火しないことを確認する（cargo test は debug ビルド）。
#[tokio::test]
async fn me_export_queries_run_inside_read_transaction() {
    let app = setup_me_export_app().await;
    let export = me_export_body(&app, "alice").await;
    assert_eq!(export["version"], 1);

    // `me_export` から `db.transaction()` / `tx.commit()` を外す mutation を
    // かけると、autocommit 状態で collect_export_snapshot が呼ばれ、
    // debug_assert! が失敗してこのテストが落ちる。
}

/// エクスポート実行中に別接続から BAN 書き込みを試みても、
/// エクスポート結果が書き込み前の単一時点スナップショットになることを検証する。
///
/// 書き込み接続は `BEGIN IMMEDIATE` で BAN 更新と監査ログ挿入を保持したまま
/// エクスポートを実行する。未コミットの書き込みは別接続から見えないため、
/// エクスポートは書き込み前の状態を一貫して返す。全12クエリが同じ読み取り
/// トランザクションに所属することは
/// `me_export_queries_run_inside_read_transaction` の debug_assert が担保する。
#[tokio::test]
async fn me_export_snapshot_consistent_under_concurrent_ban_write() {
    static DB_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = TempDbPath(std::env::temp_dir().join(format!(
        "oi-export-snapshot-{}-{}.db",
        std::process::id(),
        DB_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )));
    let _ = std::fs::remove_file(&path.0);
    let path_str = path.0.to_string_lossy().into_owned();

    let db_export = Arc::new(
        Builder::new_local(&path_str)
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    let db_writer = Builder::new_local(&path_str)
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db_export).await;
    db_export
        .execute(
            "INSERT INTO users (user_hash, public_key_der, is_banned) VALUES ('alice', X'0102', 0)",
            (),
        )
        .await
        .unwrap();

    // 別接続で BAN を開始する（まだ COMMIT しない）。
    db_writer.execute("BEGIN IMMEDIATE", ()).await.unwrap();
    db_writer
        .execute(
            "UPDATE users SET is_banned = 1, ban_until = '2027-01-01T00:00:00Z' \
             WHERE user_hash = 'alice'",
            (),
        )
        .await
        .unwrap();
    db_writer
        .execute(
            "INSERT INTO governance_audit_log \
             (log_id, action, target, actor_hash, reason, details) \
             VALUES (99, 'BAN', 'alice', 'operator', 'ban reason', 'ban details')",
            (),
        )
        .await
        .unwrap();

    let shared_state = Arc::new(AppState {
        db: db_export.clone(),
        read_db: crate::ReadDbPool::single_shared(db_export.clone()),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: true,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let app = build_router(shared_state);

    let app_for_task = app.clone();
    let export_task =
        tokio::spawn(async move { me_export_request(&app_for_task, Some("alice")).await });

    // エクスポート中、書き込み接続は BAN 更新と監査ログ挿入を未コミットのまま
    // 保持する。トランザクション内の全クエリが同じスナップショットを読むことは
    // me_export_queries_run_inside_read_transaction の debug_assert が担保する。
    // ここでは、別接続の未コミット書き込みに惑わされず書き込み前の値が
    // 一貫して返ることを検証する。
    let response = export_task.await.unwrap();

    // エクスポート完了後に書き込みを確定する。
    db_writer.execute("COMMIT", ()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap();
    let export: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    // エクスポートは書き込み前のスナップショットを返す。
    let users = export["users"].as_array().unwrap();
    assert_eq!(users.len(), 1);
    assert_eq!(
        users[0]["is_banned"], false,
        "BAN 更新前の users 行が見えること"
    );
    let audit = export["governance_audit_log"].as_array().unwrap();
    assert!(
        audit.iter().all(|row| row["action"] != "BAN"),
        "BAN 更新前の governance_audit_log が見えること: {audit:?}"
    );
}

/// 共有 Connection 上で書き込みトランザクションが BEGIN を保持している間、
/// `me_export` が write_lock を待ってから BEGIN し、500 にならずに成功することを検証する。
///
/// 旧実装は write_lock なしで `db.transaction()` を呼ぶため、並行する書き込みの
/// BEGIN と衝突して "cannot start a transaction within a transaction" の 500 になる。
/// mutation で `begin_write_tx(&state.db)` を素の `db.transaction()` に戻すと、
/// このテストは「書き込み完了前に完了してしまう」または 500 で失敗する。
#[tokio::test]
async fn me_export_waits_for_concurrent_write_transaction() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute(
        "INSERT INTO users (user_hash, public_key_der, is_banned) VALUES ('alice', X'0102', 0)",
        (),
    )
    .await
    .unwrap();

    let shared_state = Arc::new(AppState {
        db: Arc::clone(&db),
        read_db: crate::ReadDbPool::single_shared(Arc::clone(&db)),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: true,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let app = build_router(shared_state);

    // 書き込み側が BEGIN を保持したことの通知と、COMMIT を許可するチャネル。
    let (write_started_tx, write_started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let (write_done_tx, write_done_rx) = tokio::sync::oneshot::channel::<()>();

    let writer_db = Arc::clone(&db);
    let writer = tokio::spawn(async move {
        // 本番の書き込みと同じ順序: write_lock を取ってから BEGIN する。
        let guard = crate::write_lock(&writer_db)
            .await
            .unwrap()
            .lock_owned()
            .await;
        let tx = writer_db.transaction().await.unwrap();
        tx.execute(
            "INSERT INTO users (user_hash) VALUES ('concurrent_writer')",
            (),
        )
        .await
        .unwrap();
        write_started_tx.send(()).unwrap();
        // 書き込みトランザクションを意図的に保持する。
        release_rx.await.unwrap();
        tx.commit().await.unwrap();
        drop(guard);
        write_done_tx.send(()).unwrap();
    });

    // 書き込みが共有 Connection 上で BEGIN を保持するまで待つ。
    write_started_rx.await.unwrap();

    let app_for_task = app.clone();
    let mut export_task =
        tokio::spawn(async move { me_export_request(&app_for_task, Some("alice")).await });
    // エクスポート側が BEGIN を試みる機会を確実に与える。
    tokio::task::yield_now().await;

    // 書き込みが終わる前にエクスポートが完了してはいけない。
    // write_lock を取得しない旧実装では、ここで即座に 500 レスポンスが返る。
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut export_task)
            .await
            .is_err(),
        "me_export は書き込みトランザクションの完了を待つべき"
    );

    release_tx.send(()).unwrap();
    write_done_rx.await.unwrap();

    let response = tokio::time::timeout(Duration::from_secs(5), &mut export_task)
        .await
        .expect("me_export must finish after the write transaction commits")
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "write_lock 待機後は 500 にならず成功すること"
    );
    writer.await.unwrap();
}

/// ローカルファイル DB へ WAL + busy_timeout を明示設定すると
/// `PRAGMA journal_mode` が `wal` になり、停止時チェックポイントが成功する。
#[tokio::test]
async fn enable_wal_and_busy_timeout_enables_wal_on_file_db() {
    static DB_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = TempDbPath(std::env::temp_dir().join(format!(
        "oi-wal-mode-{}-{}.db",
        std::process::id(),
        DB_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )));
    let _ = std::fs::remove_file(&path.0);
    let path_str = path.0.to_string_lossy().into_owned();

    let db = Builder::new_local(&path_str)
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    crate::enable_wal_and_busy_timeout(&db).await.unwrap();

    let mut rows = db.query("PRAGMA journal_mode", ()).await.unwrap();
    let mode: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(mode, "wal", "local file DB must be in WAL mode");
    drop(rows);

    crate::checkpoint_wal(&db).await.unwrap();
}

/// WAL + 読取プール分離により、書き込みトランザクションが未コミットのまま
/// 保持されている間でも `/me/export`・`/mod/stats/public`・`GET /content/{cid}`
/// が write_lock を待たず（＝ブロックせず）、未コミット行を見ずに
/// コミット済みスナップショットを返すことを検証する。
///
/// mutation: `me_export` / `public_mod_stats` を `begin_write_tx` へ戻すと
/// 書き込み側が解放されるまでタイムアウトで失敗し、読取を書き込み接続の
/// autocommit SELECT へ戻すと未コミット行（ダーティリード）または
/// `SQLITE_BUSY` 系の失敗として検出される。
#[tokio::test]
async fn wal_read_endpoints_progress_during_uncommitted_write_tx() {
    static DB_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = TempDbPath(std::env::temp_dir().join(format!(
        "oi-wal-concurrent-{}-{}.db",
        std::process::id(),
        DB_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )));
    let _ = std::fs::remove_file(&path.0);
    let path_str = path.0.to_string_lossy().into_owned();

    // 本番 run() と同じ分離形態: 同一 Database から書き込み 1 本 + 読取 2 本を開き、
    // 全接続へ WAL + busy_timeout を明示設定する。
    let database = Builder::new_local(&path_str).build().await.unwrap();
    let write_connection = database.connect().unwrap();
    crate::enable_wal_and_busy_timeout(&write_connection)
        .await
        .unwrap();
    let mut read_connections = Vec::new();
    for _ in 0..2 {
        let read_connection = database.connect().unwrap();
        crate::enable_wal_and_busy_timeout(&read_connection)
            .await
            .unwrap();
        read_connections.push(Arc::new(read_connection));
    }
    let db = Arc::new(write_connection);
    init_schema(&db).await;

    let cid_committed = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111n";
    let cid_uncommitted = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1112";
    let body = b"wal concurrent body".to_vec();
    let checksum = sha256_hex(&body);
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some(cid_committed.to_string()),
        inflated_content_length: None,
    })
    .await;

    db.execute(
        "INSERT INTO users (user_hash, public_key_der, is_banned) VALUES ('alice', X'0102', 0)",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, title) \
         VALUES (?, 'Illustration', 'alice', ?, 'Approved', 'committed-title')",
        [cid_committed.to_string(), checksum.clone()],
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO content_audit_log (log_id, cid, old_status, new_status, changed_by, reason, entry_hash) \
         VALUES (1, ?, NULL, 'Reported', 'alice', 'committed report', 'hash-1')",
        [cid_committed.to_string()],
    )
    .await
    .unwrap();

    let shared_state = Arc::new(AppState {
        db: Arc::clone(&db),
        read_db: crate::ReadDbPool::separate(read_connections),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: true,
        jpki_trust_anchor: None,
        ipfs_gateways: vec![gateway.template.clone()],
        ipfs_timeout: Duration::from_secs(5),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let app = build_router(shared_state);

    // 書き込み側: 本番と同じ begin_write_tx で BEGIN し、未コミット行を投入して保持する。
    let (write_started_tx, write_started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let writer_db = Arc::clone(&db);
    let writer = tokio::spawn(async move {
        let (write_guard, tx) = crate::begin_write_tx(&writer_db).await.unwrap();
        tx.execute(
            "INSERT INTO contents (cid, type, owner_hash, checksum, status, title) \
             VALUES (?, 'Illustration', 'alice', 'uncommitted-checksum', 'Approved', 'uncommitted-title')",
            [cid_uncommitted.to_string()],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE contents SET status = 'Reported' WHERE cid = ?",
            [cid_committed.to_string()],
        )
        .await
        .unwrap();
        tx.execute(
            "INSERT INTO content_audit_log (log_id, cid, old_status, new_status, changed_by, reason, entry_hash) \
             VALUES (99, ?, 'Approved', 'Reported', 'alice', 'uncommitted report', 'hash-99')",
            [cid_committed.to_string()],
        )
        .await
        .unwrap();
        write_started_tx.send(()).unwrap();
        release_rx.await.unwrap();
        tx.commit().await.unwrap();
        drop(write_guard);
    });
    write_started_rx.await.unwrap();

    // /me/export: ブロックせず 200、未コミット行は見えず、status はコミット済みの Approved。
    let export_response = tokio::time::timeout(
        Duration::from_secs(5),
        me_export_request(&app, Some("alice")),
    )
    .await
    .expect("me_export must not block on the write transaction in WAL mode");
    assert_eq!(export_response.status(), StatusCode::OK);
    let bytes = to_bytes(export_response.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap();
    let export: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let contents = export["contents"].as_array().unwrap();
    assert_eq!(
        contents.len(),
        1,
        "uncommitted content must not be exported"
    );
    assert_eq!(contents[0]["cid"], cid_committed);
    assert_eq!(
        contents[0]["status"], "Approved",
        "uncommitted status update must not be visible"
    );
    assert!(!export.to_string().contains("uncommitted-title"));

    // /mod/stats/public: ブロックせず 200、集計はコミット済み 1 件のまま（ダーティ集計なし）。
    let stats_response = tokio::time::timeout(
        Duration::from_secs(5),
        send_public_mod_stats_request(&app, Some("alice")),
    )
    .await
    .expect("public_mod_stats must not block on the write transaction in WAL mode");
    assert_eq!(stats_response.status(), StatusCode::OK);
    let bytes = to_bytes(stats_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed: PublicModStatsResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        parsed.totals.reports, 1,
        "uncommitted audit row must not be counted"
    );

    // GET /content/{cid}: ブロックせず 200、未コミットな Reported 更新は見えない。
    let token = generate_token(TEST_JWT_SECRET, "alice").await;
    let content_response = tokio::time::timeout(
        Duration::from_secs(5),
        app.clone().oneshot(with_peer(
            Request::get(format!("/content/{cid_committed}"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        )),
    )
    .await
    .expect("get_content must not block on the write transaction in WAL mode")
    .unwrap();
    assert_eq!(content_response.status(), StatusCode::OK);
    let bytes = to_bytes(content_response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], &body[..]);

    // 書き込みを確定すると、次回エクスポートには未コミット行が含まれる。
    release_tx.send(()).unwrap();
    writer.await.unwrap();
    let committed = me_export_body(&app, "alice").await;
    let contents = committed["contents"].as_array().unwrap();
    assert_eq!(contents.len(), 2, "committed content must be exported");
    assert!(
        contents.iter().any(|row| row["cid"] == cid_uncommitted),
        "committed cid must appear after commit: {contents:?}"
    );
}

/// `/me/export`: 1 テーブルが上限を超えたら部分データを返さず 413 を返す。
#[tokio::test]
async fn me_export_rejects_rows_exceeding_per_table_limit() {
    let (app, db) = setup_app_with_db().await;
    // 上限 + 1 行を一括投入する（上限ちょうどの行では超過にならない契約）。
    // favorites は (user_hash, cid) UNIQUE のため、主キーで一意な transactions を使う。
    db.execute(
        "INSERT INTO transactions (tx_id, cid, sender_hash, receiver_hash, amount, tx_hash) \
         WITH RECURSIVE seq(n) AS (\
             SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n <= ?\
         ) \
         SELECT n, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g', 'test_user', NULL, 1, 'bulk-' || n FROM seq",
        [crate::export::MAX_EXPORT_ROWS_PER_TABLE],
    )
    .await
    .unwrap();

    let response = me_export_request(&app, Some("test_user")).await;
    assert_eq!(
        response.status(),
        StatusCode::PAYLOAD_TOO_LARGE,
        "export over the per-table limit must be rejected with 413, not truncated"
    );
}
