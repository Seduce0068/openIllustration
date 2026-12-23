use super::*;

// ---- ADR-0004: 期限到達の自動検知（ワーカー共通処理） ----

#[test]
fn test_moderation_finalize_interval_defaults_and_bounds() {
    use std::time::Duration;
    assert_eq!(
        crate::moderation_finalize_interval(None),
        Duration::from_secs(300)
    );
    assert_eq!(
        crate::moderation_finalize_interval(Some("60")),
        Duration::from_secs(60)
    );
    assert_eq!(
        crate::moderation_finalize_interval(Some("29")),
        Duration::from_secs(300),
        "too short must fall back"
    );
    assert_eq!(
        crate::moderation_finalize_interval(Some("3601")),
        Duration::from_secs(300),
        "too long must fall back"
    );
    assert_eq!(
        crate::moderation_finalize_interval(Some("abc")),
        Duration::from_secs(300)
    );
}

#[test]
fn test_graceful_drain_timeout_defaults_and_bounds() {
    use std::time::Duration;
    assert_eq!(crate::graceful_drain_timeout(None), Duration::from_secs(30));
    assert_eq!(
        crate::graceful_drain_timeout(Some("5")),
        Duration::from_secs(5)
    );
    assert_eq!(
        crate::graceful_drain_timeout(Some("0")),
        Duration::from_secs(30),
        "zero must fall back"
    );
    assert_eq!(
        crate::graceful_drain_timeout(Some("301")),
        Duration::from_secs(30),
        "over the maximum must fall back"
    );
    assert_eq!(
        crate::graceful_drain_timeout(Some("bad")),
        Duration::from_secs(30)
    );
    // ADR-0013 P4: REQUEST_TIMEOUT_SECS は drain と同じ既定・範囲を共有する。
    assert_eq!(crate::request_timeout_secs(None), 30);
    assert_eq!(crate::request_timeout_secs(Some("1")), 1);
    assert_eq!(crate::request_timeout_secs(Some("300")), 300);
    assert_eq!(
        crate::request_timeout_secs(Some("0")),
        30,
        "zero must fall back"
    );
    assert_eq!(
        crate::request_timeout_secs(Some("301")),
        30,
        "over the maximum must fall back"
    );
    assert_eq!(crate::request_timeout_secs(Some("bad")), 30);
    assert_eq!(
        crate::request_timeout_secs_from_env(common::env::EnvValue::Missing),
        30
    );
    assert_eq!(
        crate::request_timeout_duration(Some("5")),
        Duration::from_secs(5)
    );
}

#[tokio::test]
async fn test_finalize_due_reports_skips_before_deadline() {
    let (_app, db) = setup_mod_app().await;
    let count = crate::finalize_due_reports(&db).await.unwrap();
    assert_eq!(count, 0, "a fresh report must not be auto-finalized");

    let mut rows = db
        .query("SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'", ())
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(status, "Reported");
}

#[tokio::test]
async fn test_finalize_due_reports_concludes_expired_report() {
    let (_app, db) = setup_mod_app().await;
    expire_report(&db, 1).await;

    let count = crate::finalize_due_reports(&db).await.unwrap();
    assert_eq!(count, 1, "the expired report must be auto-finalized");

    let mut rows = db
        .query("SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'", ())
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status, "Approved",
        "zero votes means quorum-not-met dismissal"
    );

    let mut rows = db
        .query("SELECT concluded_at FROM reports WHERE report_id = 1", ())
        .await
        .unwrap();
    let concluded: Option<String> = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert!(concluded.is_some(), "conclusion time must be recorded");

    let again = crate::finalize_due_reports(&db).await.unwrap();
    assert_eq!(again, 0, "finalization must be idempotent");
}

#[tokio::test]
async fn test_finalize_due_reports_handles_multiple_reports() {
    let (_app, db) = setup_mod_app().await;
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111c', 'Novel', 'owner', 'def', 'Reported')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO reports (report_id, target_cid, reason, deadline_at)
             VALUES (2, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111c', 'second', datetime('now', '-1 day'))",
        (),
    )
    .await
    .unwrap();
    expire_report(&db, 1).await;

    let count = crate::finalize_due_reports(&db).await.unwrap();
    assert_eq!(count, 2, "all expired reports must be finalized");
}

// ---- 同一コネクション上のトランザクション競合 ----

#[tokio::test]
async fn concurrent_transactions_on_shared_connection_are_serialized() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('owner')", ())
        .await
        .unwrap();

    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let tasks: Vec<_> = (0..2)
        .map(|index| {
            let db = Arc::clone(&db);
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                gate.wait().await;
                let lock = crate::write_lock(&db).await.unwrap();
                let _guard = lock.lock().await;
                let tx = db.transaction().await.unwrap();
                tx.execute(
                    "INSERT INTO users (user_hash) VALUES (?)",
                    [format!("concurrent_{index}")],
                )
                .await
                .unwrap();
                tx.commit().await.unwrap();
            })
        })
        .collect();

    for task in tasks {
        task.await.unwrap();
    }

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM users WHERE user_hash LIKE 'concurrent_%'",
            (),
        )
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 2, "both transactions must succeed without DB errors");
}

#[tokio::test]
async fn concurrent_votes_do_not_conflict_with_finalization() {
    use std::sync::Arc as StdArc;

    let (app, db) = setup_mod_app().await;
    // 投票は期限内に通しつつ、finalize 用には期限切れの別通報を作る。
    // これにより同一 Connection 上で投票トランザクションと確定トランザクションが競合する。
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111F', 'Novel', 'owner', 'abc', 'Reported')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO reports (report_id, target_cid, reason, deadline_at)
             VALUES (2, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111F', 'due', datetime('now', '-1 day'))",
        (),
    )
    .await
    .unwrap();

    let app = StdArc::new(app);
    let mut jurors = Vec::new();
    for _ in 0..4 {
        jurors.push(insert_juror(&db).await);
    }

    let barrier = StdArc::new(tokio::sync::Barrier::new(5));
    let mut tasks = Vec::new();
    for (juror, key) in jurors {
        let app = StdArc::clone(&app);
        let barrier = StdArc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            send_signed_vote(app.as_ref(), 1, "Reject", &juror, &key).await
        }));
    }
    let db_for_finalize = StdArc::new(db);
    let finalize_db = StdArc::clone(&db_for_finalize);
    let finalize_barrier = StdArc::clone(&barrier);
    tasks.push(tokio::spawn(async move {
        finalize_barrier.wait().await;
        let _ = crate::finalize_due_reports(finalize_db.as_ref())
            .await
            .unwrap();
        StatusCode::OK
    }));

    let mut statuses = Vec::new();
    for task in tasks {
        statuses.push(task.await.unwrap());
    }
    assert!(
        statuses.iter().all(|status| *status == StatusCode::OK),
        "all concurrent operations must succeed: {statuses:?}"
    );
}

#[tokio::test]
async fn concurrent_begin_without_lock_is_rejected() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let tasks: Vec<_> = (0..2)
        .map(|_| {
            let db = Arc::clone(&db);
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                barrier.wait().await;
                db.transaction().await
            })
        })
        .collect();
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    let ok = results.iter().filter(|r| r.is_ok()).count();
    let failed = results.iter().filter(|r| r.is_err()).count();
    assert_eq!(ok, 1, "exactly one BEGIN should succeed");
    assert_eq!(failed, 1, "a second concurrent BEGIN should fail");
}

/// 単一ライター検出: 生存 PID のロックがある場合は取得を拒否する。
#[test]
fn test_instance_lock_rejects_live_pid() {
    let dir = std::env::temp_dir().join(format!(
        "openillustration_instance_lock_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lock = dir.join("instance.db.instance.lock");

    // 自分自身の PID を書き込むと生存と判定され、2回目の取得は拒否される。
    std::fs::write(&lock, format!("{}\n", std::process::id())).unwrap();
    assert!(crate::acquire_instance_lock(lock.to_str().unwrap()).is_err());

    // ロックファイルを削除すれば再取得できる。
    std::fs::remove_file(&lock).unwrap();
    assert!(crate::acquire_instance_lock(lock.to_str().unwrap()).is_ok());
    let contents = std::fs::read_to_string(&lock).unwrap();
    assert_eq!(crate::parse_instance_lock(&contents).0, std::process::id());

    // 読取失敗（存在しない先を指す壊れた symlink）は stale とみなさず拒否（fail-closed）。
    // root では chmod 000 が効かないため symlink で読取エラーを再現する。
    std::fs::remove_file(&lock).unwrap();
    std::os::unix::fs::symlink("missing-target", &lock).unwrap();
    assert!(crate::acquire_instance_lock(lock.to_str().unwrap()).is_err());
    // 読取失敗時にロックを削除していないこと（symlink が残っていること）を確認する。
    assert!(std::fs::symlink_metadata(&lock).is_ok());
    assert_eq!(
        std::fs::read_link(&lock).unwrap(),
        std::path::Path::new("missing-target")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 死んだ PID のロックは stale として回収できる。
#[test]
fn test_instance_lock_recovers_stale_lock() {
    let dir = std::env::temp_dir().join(format!(
        "openillustration_stale_lock_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lock = dir.join("instance.db.instance.lock");
    std::fs::write(&lock, "99999999\n").unwrap();

    assert!(crate::acquire_instance_lock(lock.to_str().unwrap()).is_ok());
    let contents = std::fs::read_to_string(&lock).unwrap();
    assert_eq!(crate::parse_instance_lock(&contents).0, std::process::id());

    let _ = std::fs::remove_dir_all(&dir);
}

/// ロックファイルの Newtype パース（旧形式 PID のみ／新形式 PID+starttime）。
#[test]
fn test_instance_lock_parse_formats() {
    assert_eq!(crate::parse_instance_lock("123\n"), (123, None));
    assert_eq!(crate::parse_instance_lock("123\n456\n"), (123, Some(456)));
    assert_eq!(crate::parse_instance_lock("bad\n"), (0, None));
    assert_eq!(crate::parse_instance_lock(""), (0, None));
}

/// 生存 PID だが starttime が異なるロックは stale として回収できる（PID 再利用対策）。
#[test]
fn test_instance_lock_rejects_reused_pid_with_different_starttime() {
    let dir = std::env::temp_dir().join(format!(
        "openillustration_reused_pid_lock_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lock = dir.join("instance.db.instance.lock");

    let starttime = crate::read_proc_starttime(std::process::id()).unwrap_or(1);
    std::fs::write(
        &lock,
        format!("{}\n{}\n", std::process::id(), starttime.wrapping_add(1)),
    )
    .unwrap();
    assert!(
        crate::acquire_instance_lock(lock.to_str().unwrap()).is_ok(),
        "a mismatched starttime must be treated as stale"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---- refresh token cleanup ----

#[tokio::test]
async fn test_purge_expired_refresh_tokens() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    // 有効なトークンと期限切れトークンを挿入する。
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
             VALUES ('valid', 'u', 'f', '2099-01-01T00:00:00+00:00')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
             VALUES ('expired', 'u', 'f', '2000-01-01T00:00:00+00:00')",
        (),
    )
    .await
    .unwrap();

    let purged = crate::purge_expired_refresh_tokens(&db).await.unwrap();
    assert_eq!(purged, Some(1), "only the expired token must be purged");

    let mut rows = db
        .query("SELECT token_hash FROM refresh_tokens", ())
        .await
        .unwrap();
    let mut remaining = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        remaining.push(row.get::<String>(0).unwrap());
    }
    assert_eq!(remaining, vec!["valid"]);
}

/// refresh purge は SQLite の datetime() で正規化して比較するため、
/// タイムゾーン表記の差で辞書順が逆転しても正しく回収／保持される。
#[tokio::test]
async fn test_purge_expired_refresh_tokens_normalizes_timezone() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    let now = chrono::Utc::now();
    let east = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
    let west = chrono::FixedOffset::west_opt(9 * 3600).unwrap();

    // 実時刻は 2 時間前（期限切れ）だが +09:00 表記の壁時計は now より後に来るため、
    // 文字列比較なら回収されない。
    let expired = (now - chrono::Duration::hours(2))
        .with_timezone(&east)
        .to_rfc3339();
    // 実時刻は 2 時間後（有効）だが -09:00 表記の壁時計は now より前に来るため、
    // 文字列比較なら誤って回収される。
    let valid = (now + chrono::Duration::hours(2))
        .with_timezone(&west)
        .to_rfc3339();

    for (token_hash, expires_at) in [
        ("expired-tz", expired.as_str()),
        ("valid-tz", valid.as_str()),
    ] {
        db.execute(
            "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
             VALUES (?, 'u', 'f', ?)",
            (token_hash, expires_at),
        )
        .await
        .unwrap();
    }

    let purged = crate::purge_expired_refresh_tokens(&db).await.unwrap();
    assert_eq!(
        purged,
        Some(1),
        "only the actually expired token must be purged"
    );

    let mut rows = db
        .query("SELECT token_hash FROM refresh_tokens", ())
        .await
        .unwrap();
    let mut remaining = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        remaining.push(row.get::<String>(0).unwrap());
    }
    assert_eq!(remaining, vec!["valid-tz"]);
}

#[tokio::test]
async fn test_purge_stale_revoked_subs() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    let now = chrono::Utc::now().timestamp();
    // 保持期間は refresh TTL（30 日）+ マージンへ延長済み。
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('old', ?)",
        [now - 30 * 24 * 60 * 60 - 3600],
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('recent', ?)",
        [now],
    )
    .await
    .unwrap();

    let purged = crate::purge_stale_revoked_subs(&db).await.unwrap();
    assert_eq!(purged, Some(1), "only the stale revocation must be purged");

    let mut rows = db.query("SELECT sub FROM revoked_subs", ()).await.unwrap();
    let mut remaining = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        remaining.push(row.get::<String>(0).unwrap());
    }
    assert_eq!(remaining, vec!["recent"]);
}

/// revoked_subs の保持期間はリフレッシュトークン TTL（30 日）+ マージン。
/// セッション TTL（24h）を超えても refresh が有効な間は閾値を残し、
/// 30 日を超えた古い閾値だけを回収する境界を検証する。
#[tokio::test]
async fn test_purge_stale_revoked_subs_keeps_refresh_window() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    let now = chrono::Utc::now().timestamp();
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('within_refresh', ?)",
        [now - 25 * 60 * 60],
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('beyond_retention', ?)",
        [now - 31 * 24 * 60 * 60],
    )
    .await
    .unwrap();

    let purged = crate::purge_stale_revoked_subs(&db).await.unwrap();
    assert_eq!(purged, Some(1), "30 日を超えた閾値だけ回収されること");

    let mut rows = db.query("SELECT sub FROM revoked_subs", ()).await.unwrap();
    let mut remaining = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        remaining.push(row.get::<String>(0).unwrap());
    }
    assert_eq!(remaining, vec!["within_refresh"]);
}

#[tokio::test]
async fn test_purge_stale_revoked_sessions() {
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
        "INSERT INTO revoked_sessions (sid, revoked_at) VALUES ('old', '2000-01-01 00:00:00')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO revoked_sessions (sid, revoked_at) VALUES ('recent', datetime('now'))",
        (),
    )
    .await
    .unwrap();

    // メモリの positive-only キャッシュにも同じ sid を入れておき、purge 成功時に
    // 同じカットオフの sid だけが反映的に削除されることを固定する。
    let cache = Arc::new(std::sync::Mutex::new(std::collections::HashSet::from([
        "old".to_string(),
        "recent".to_string(),
        "other-instance".to_string(),
    ])));
    let purged = crate::purge_stale_revoked_sessions_with_cache(&db, None, Some(cache.as_ref()))
        .await
        .unwrap();
    assert_eq!(purged, Some(1), "only the stale revocation must be purged");

    let mut rows = db
        .query("SELECT sid FROM revoked_sessions", ())
        .await
        .unwrap();
    let mut remaining = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        remaining.push(row.get::<String>(0).unwrap());
    }
    assert_eq!(remaining, vec!["recent"]);

    let cached = cache.lock().unwrap();
    assert!(
        !cached.contains("old"),
        "purge した sid はメモリからも消える"
    );
    assert!(cached.contains("recent"), "生存 sid はメモリに残る");
    assert!(
        cached.contains("other-instance"),
        "DB の削除対象ではない sid は維持する"
    );
}

// ---- liveness / readiness ----

#[tokio::test]
async fn test_readiness_ok_and_shutting_down() {
    let (app, _db) = setup_app_with_db().await;

    let live = app
        .clone()
        .oneshot(with_peer(
            Request::get("/health").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(live.status(), StatusCode::OK);

    let ready = app
        .clone()
        .oneshot(with_peer(
            Request::get("/ready").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_readiness_returns_503_while_shutting_down() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    let shutting_down = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let state = Arc::new(AppState {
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
        shutting_down,
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let app = build_router(state);

    let response = app
        .oneshot(with_peer(
            Request::get("/ready").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn test_readiness_requires_ipv6_peer() {
    let (app, _db) = setup_app_with_db().await;
    let response = app
        .oneshot(with_peer(
            Request::get("/ready").body(Body::empty()).unwrap(),
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        ))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "readiness must not bypass the IP gate"
    );
}
