use super::*;

/// 認証済みで運用操作を呼ぶ
async fn send_mod_action(
    app: &Router,
    path: &str,
    sub: &str,
    body: serde_json::Value,
) -> StatusCode {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post(path)
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!("Bearer {}", generate_token(TEST_JWT_SECRET, sub).await),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    response.status()
}

#[tokio::test]
async fn test_ban_requires_configured_operator() {
    let (app, db) = setup_mod_app().await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();

    let status = send_mod_action(
        &app,
        "/mod/operators/target/ban",
        "operator",
        json!({"reason": "illegal content", "duration_days": 30}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "unconfigured operators must be denied"
    );

    let mut rows = db
        .query("SELECT COUNT(*) FROM governance_audit_log", ())
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 0,
        "denied operations must not be recorded as actions"
    );
}

#[tokio::test]
async fn test_configured_operator_can_ban_with_audit() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();

    let status = send_mod_action(
        &app,
        "/mod/operators/target/ban",
        "operator",
        json!({"reason": "  repeated violations  ", "duration_days": 30}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let mut rows = db
        .query(
            "SELECT is_banned, banned_at FROM users WHERE user_hash = 'target'",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let banned: bool = row.get(0).unwrap();
    let banned_at: Option<String> = row.get(1).unwrap();
    assert!(banned);
    assert!(banned_at.is_some());

    let mut rows = db
        .query(
            "SELECT action, target, actor_hash, reason, details FROM governance_audit_log",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let action: String = row.get(0).unwrap();
    let target: String = row.get(1).unwrap();
    let actor: String = row.get(2).unwrap();
    let reason: String = row.get(3).unwrap();
    let details: Option<String> = row.get(4).unwrap();
    assert_eq!(action, "BAN");
    assert_eq!(target, "target");
    assert_eq!(actor, "operator");
    assert_eq!(reason, "repeated violations", "reason must be trimmed");
    assert!(details.unwrap().contains("30"));
}

/// BAN で BAN 以前に発行済みの JWT / 未使用 refresh token が即失効し、
/// sub の revoked_subs 閾値が in-memory と DB の両方へ記録される。
#[tokio::test]
async fn test_ban_revokes_existing_sessions_and_refresh_tokens() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();

    // BAN 前に発行された有効な JWT（24h）。
    let issued_at = chrono::Utc::now().timestamp() as usize;
    let target_token = encode(
        &Header::default(),
        &Claims {
            sub: "target".to_string(),
            exp: issued_at + 24 * 3600,
            sid: None,
            iat: Some(issued_at),
        },
        &EncodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
    )
    .unwrap();

    // BAN 前は API を利用できる。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {target_token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "BAN 前の JWT は有効");

    // BAN 前に発行された未使用 refresh token。
    let refresh = "target_unused_refresh_before_ban";
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES (?, 'target', 'target-family', '2099-01-01T00:00:00+00:00')",
        [hex::encode(Sha2Sha256::digest(refresh.as_bytes()))],
    )
    .await
    .unwrap();

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "immediate revocation", "duration_days": 30}),
        )
        .await,
        StatusCode::OK
    );

    // 既存 JWT は失効閾値により拒否される（in-memory 記録の検証）。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {target_token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "BAN 以前の JWT は即座に拒否される"
    );

    // 未使用 refresh token が DB 上で消費されている。
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE sub = 'target' AND used_at IS NULL",
            (),
        )
        .await
        .unwrap();
    let active: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(active, 0, "BAN で未使用 refresh token を消費する");
    let (status, _, _) = post_refresh(&app, refresh).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "BAN 以前の refresh token から延長できない"
    );

    // 再起動後も効く DB の失効閾値が記録されている。
    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = 'target'",
            (),
        )
        .await
        .unwrap();
    let row = rows
        .next()
        .await
        .unwrap()
        .expect("ban_user must record a revoked_subs threshold");
    let recorded: i64 = row.get(0).unwrap();
    let now = chrono::Utc::now().timestamp();
    assert!(
        (now - recorded).abs() <= 120,
        "revoked_at must be ~now: {recorded}"
    );
}

/// 回帰: ban_user はメモリ閾値の更新より前に DB 側の失効をコミットする。
/// メモリ lock が poison で失敗しても DB の閾値が残り、再起動後も失効が維持される。
#[tokio::test]
async fn test_ban_commits_db_threshold_before_memory_update() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();

    let revoked_subs_before: Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let poison_target = Arc::clone(&revoked_subs_before);
    let _ = std::thread::spawn(move || {
        let _guard = poison_target.lock().unwrap();
        panic!("poison revoked_subs_before");
    })
    .join();
    assert!(revoked_subs_before.is_poisoned());

    let state = Arc::new(AppState {
        db: Arc::new(db.clone()),
        read_db: crate::ReadDbPool::single_shared(Arc::new(db.clone())),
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
        revoked_subs_before,
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::from(["operator".to_string()])),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![HeaderValue::from_static("http://localhost:8080")],
    });
    // AuthClaims extractor は revoked_subs_before ではなく DB を読むため、
    // poison でハンドラへの到達が塞がることはない。ここでは ban_user を直接
    // 呼び、ban_user 自身がコミット後のメモリ更新で poison 失敗することと、
    // DB 側の閾値が先にコミット済みであることを検証する。
    let result = crate::ban_user(
        State(Arc::clone(&state)),
        crate::AuthClaims(Claims {
            sub: "operator".to_string(),
            exp: (chrono::Utc::now().timestamp() + 3600) as usize,
            sid: None,
            iat: Some(chrono::Utc::now().timestamp() as usize),
        }),
        Path("target".to_string()),
        Json(crate::BanRequest {
            reason: "restart window regression".to_string(),
            duration_days: None,
        }),
    )
    .await;

    // ADR-0013 P4: メモリ更新の poison は警告へ格下げし、DB 閾値のコミットと
    // 未使用リフレッシュトークン消費を必ず完了する（back-channel と同契約）。
    assert!(
        result.is_ok(),
        "poisoned cache must not block the committed revocation and token cleanup"
    );

    let mut rows = db
        .query("SELECT COUNT(*) FROM revoked_subs WHERE sub = 'target'", ())
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 1,
        "DB threshold must be committed before the in-memory update"
    );
}

/// ban_user のメモリ失効閾値が古い値で退行しないことを固定する。
/// 退行すると /auth/refresh が小さい iat を採番し、発行直後の JWT が失効する。
#[tokio::test]
async fn test_ban_memory_threshold_is_monotonic() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();
    let before: Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let state = Arc::new(AppState {
        db: Arc::new(db.clone()),
        read_db: crate::ReadDbPool::single_shared(Arc::new(db.clone())),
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
        revoked_subs_before: Arc::clone(&before),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::from(["operator".to_string()])),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let claims = || {
        crate::AuthClaims(Claims {
            sub: "operator".to_string(),
            exp: (chrono::Utc::now().timestamp() + 3600) as usize,
            sid: None,
            iat: Some(chrono::Utc::now().timestamp() as usize),
        })
    };
    // 1回目: 大きい閾値を書き込む。
    before
        .lock()
        .unwrap()
        .insert("target".to_string(), 2_000_000_000);
    let _ = crate::ban_user(
        State(Arc::clone(&state)),
        claims(),
        Path("target".to_string()),
        Json(crate::BanRequest {
            reason: "first ban".to_string(),
            duration_days: None,
        }),
    )
    .await
    .unwrap();
    // 2回目: 現在時刻由来の小さい revoked_at でもメモリ閾値は退行しない。
    let result = crate::ban_user(
        State(Arc::clone(&state)),
        claims(),
        Path("target".to_string()),
        Json(crate::BanRequest {
            reason: "second ban".to_string(),
            duration_days: None,
        }),
    )
    .await;
    // DB 側 UPSERT が古い閾値を拒否するため、2回目はエラーになり得る。
    // いずれにせよメモリ閾値は最大値を保持しなければならない。
    let _ = result;
    let threshold = *before.lock().unwrap().get("target").unwrap();
    assert_eq!(
        threshold, 2_000_000_000,
        "in-memory revocation threshold must not regress"
    );
}

/// シグナル受信前は drain_timeout を超えてもサーバーが生存し続けることを固定する。
/// 旧実装 `timeout(drain_timeout, server)` へ戻すとこのテストが失敗する。
#[tokio::test]
async fn test_server_drain_timeout_applies_only_after_shutdown_signal() {
    let (_tx, rx) = tokio::sync::watch::channel(());
    let short_timeout = Duration::from_millis(20);

    // シグナル無し: 実際のサーバーは無期限に動く。ここでは 100ms の future を
    // 20ms の timeout と競わせ、シグナルが無ければ timeout が効かないことを検証する。
    let server = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok::<(), std::io::Error>(())
    };
    let mut pinned = std::pin::pin!(server);
    let start = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_millis(200),
        crate::await_server_with_drain_timeout(pinned.as_mut(), rx, short_timeout),
    )
    .await
    .expect("outer guard must not fire");
    assert!(result.is_ok(), "no signal => no drain timeout");
    assert!(
        start.elapsed() >= Duration::from_millis(80),
        "server future must have been awaited to completion"
    );

    // シグナル有り: drain_timeout が適用され、server が完了しなければ timeout になる。
    let (tx2, rx2) = tokio::sync::watch::channel(());
    tx2.send(()).unwrap();
    let hanging = async { std::future::pending::<Result<(), std::io::Error>>().await };
    let mut pinned2 = std::pin::pin!(hanging);
    let result = crate::await_server_with_drain_timeout(pinned2.as_mut(), rx2, short_timeout).await;
    assert!(result.is_err(), "signal received => drain timeout applies");
    assert_eq!(result.unwrap_err(), "drain timed out");
}

#[tokio::test]
async fn test_ban_rejects_self_and_invalid_input() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/operator/ban",
            "operator",
            json!({"reason": "self", "duration_days": null}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "self-ban must be rejected"
    );
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "bad duration", "duration_days": 0}),
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "   ", "duration_days": 1}),
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/missing/ban",
            "operator",
            json!({"reason": "missing", "duration_days": null}),
        )
        .await,
        StatusCode::NOT_FOUND
    );

    let mut rows = db
        .query("SELECT COUNT(*) FROM governance_audit_log", ())
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 0, "rejected operations must not be recorded");
}

#[tokio::test]
async fn test_banned_operator_cannot_ban() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute(
        "INSERT INTO users (user_hash, is_banned) VALUES ('operator', TRUE), ('target', FALSE)",
        (),
    )
    .await
    .unwrap();

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "illegal", "duration_days": null}),
        )
        .await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn test_unban_restores_user_with_audit() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute(
        "INSERT INTO users (user_hash, is_banned, banned_at) VALUES ('target', TRUE, datetime('now'))",
        (),
    )
    .await
    .unwrap();
    let before_epoch = chrono::Utc::now().timestamp();

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/unban",
            "operator",
            json!({"reason": "appeal accepted"}),
        )
        .await,
        StatusCode::OK
    );

    let mut rows = db
        .query(
            "SELECT is_banned, banned_at FROM users WHERE user_hash = 'target'",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let banned: bool = row.get(0).unwrap();
    let banned_at: Option<String> = row.get(1).unwrap();
    assert!(!banned);
    assert!(banned_at.is_none());

    let mut rows = db
        .query("SELECT action, reason FROM governance_audit_log", ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let action: String = row.get(0).unwrap();
    let reason: String = row.get(1).unwrap();
    assert_eq!(action, "UNBAN");
    assert_eq!(reason, "appeal accepted");

    // 行不存在フォールバック: is_banned=TRUE なのに revoked_subs 行が無い場合でも
    // UPDATE の影響件数を検査して同じ tx で閾値行を INSERT し、旧 JWT の復活を防ぐ。
    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = 'target'",
            (),
        )
        .await
        .unwrap();
    let row = rows
        .next()
        .await
        .unwrap()
        .expect("is_banned=TRUE で revoked_subs 行が無い場合も UNBAN が閾値行を作成すること");
    let revoked_at: i64 = row.get(0).unwrap();
    assert!(
        revoked_at >= before_epoch,
        "フォールバック INSERT は UNBAN 時刻以降の epoch を保持すること"
    );

    // 再送冪等性: 同一 UNBAN をもう一度送っても 200、監査は1行のまま、
    // revoked_subs の閾値は前進しない（再認証済みの有効セッションを守る）。
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/unban",
            "operator",
            json!({"reason": "appeal accepted"}),
        )
        .await,
        StatusCode::OK
    );
    let audit_count: i64 = db
        .query(
            "SELECT COUNT(*) FROM governance_audit_log WHERE action = 'UNBAN' AND target = 'target'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(
        audit_count, 1,
        "replayed UNBAN must not duplicate the audit row"
    );
    let current_epoch: i64 = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = 'target'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(
        current_epoch, revoked_at,
        "replayed UNBAN must not advance the revocation threshold"
    );
}

/// UNBAN は BAN 由来の revoked_subs 閾値を削除せず、sub epoch を現在時刻へ進める。
/// 旧 JWT（iat <= 旧閾値）は失効のまま残り、refresh も再認証まで拒否される。
/// back-channel logout 由来の閾値も消さずに保持する（DB 正本を検証）。
/// 関数名は既存契約の名前を維持したまま、oracle を epoch 前進へ更新している。
#[tokio::test]
async fn test_unban_clears_revoked_subs_threshold() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute(
        "INSERT INTO users (user_hash, is_banned) VALUES ('target', TRUE)",
        (),
    )
    .await
    .unwrap();
    let old_threshold = chrono::Utc::now().timestamp();
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('target', ?)",
        [old_threshold],
    )
    .await
    .unwrap();

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/unban",
            "operator",
            json!({"reason": "appeal accepted"}),
        )
        .await,
        StatusCode::OK
    );

    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = 'target'",
            (),
        )
        .await
        .unwrap();
    let epoch: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert!(
        epoch >= old_threshold,
        "UNBAN で失効閾値が削除されず epoch が進むこと"
    );
    assert!(
        crate::is_sub_revoked(&db, "target", Some(old_threshold as usize))
            .await
            .unwrap(),
        "旧 JWT の iat は UNBAN 後も失効したままであること"
    );
}

// ---- BAN 期限（ban_until）: duration_days から期限を設定し、判定側で時刻比較する ----

/// 期限付き BAN の陪審員で投票APIを呼ぶ。`None` は ban_until=NULL（無期限）。
async fn vote_status_with_ban_deadline(deadline_modifier: Option<&str>) -> StatusCode {
    let (app, db) = setup_mod_app().await;
    let (juror, key) = insert_juror(&db).await;
    match deadline_modifier {
        Some(modifier) => {
            db.execute(
                "UPDATE users SET is_banned = TRUE, ban_until = datetime('now', ?) WHERE user_hash = ?",
                [modifier.to_string(), juror.clone()],
            )
            .await
            .unwrap();
        }
        None => {
            db.execute(
                "UPDATE users SET is_banned = TRUE, ban_until = NULL WHERE user_hash = ?",
                [juror.clone()],
            )
            .await
            .unwrap();
        }
    }
    send_signed_vote(&app, 1, "Reject", &juror, &key).await
}

/// BAN 期限: duration_days=1 で ban_until が約1日後に設定される（DB確認）。
#[tokio::test]
async fn test_ban_sets_ban_until_for_duration() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "timed ban", "duration_days": 1}),
        )
        .await,
        StatusCode::OK
    );

    let mut rows = db
        .query(
            "SELECT is_banned, banned_at, ban_until FROM users WHERE user_hash = 'target'",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let banned: bool = row.get(0).unwrap();
    let banned_at: Option<String> = row.get(1).unwrap();
    let ban_until: Option<String> = row.get(2).unwrap();
    assert!(banned, "BAN 対象は is_banned=TRUE のまま");
    assert!(banned_at.is_some(), "banned_at は従来どおり設定される");

    let stored = ban_until.expect("duration_days 指定時は ban_until が設定される");
    let parsed = chrono::NaiveDateTime::parse_from_str(&stored, "%Y-%m-%d %H:%M:%S")
        .unwrap_or_else(|error| {
            panic!("ban_until は SQLite datetime() 形式であるべき: {stored}: {error}")
        });
    let expected = chrono::Utc::now().naive_utc() + chrono::Duration::days(1);
    assert!(
        (parsed - expected).num_seconds().abs() <= 120,
        "ban_until は約1日後であるべき: {stored}"
    );

    // 期限切れの期間付き BAN は is_banned=TRUE のまま残る。再 BAN が CAS で
    // 無効化されず、ban_until が未来へ更新され監査行が1件増えることを固定する。
    db.execute(
        "UPDATE users SET ban_until = datetime('now', '-1 day') WHERE user_hash = 'target'",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "re-ban after expiry", "duration_days": 2}),
        )
        .await,
        StatusCode::OK
    );
    let mut rows = db
        .query("SELECT ban_until FROM users WHERE user_hash = 'target'", ())
        .await
        .unwrap();
    let renewed: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    let renewed = chrono::NaiveDateTime::parse_from_str(&renewed, "%Y-%m-%d %H:%M:%S").unwrap();
    assert!(
        renewed > chrono::Utc::now().naive_utc(),
        "expired ban must be renewed into the future: {renewed}"
    );
    let audit_count: i64 = db
        .query(
            "SELECT COUNT(*) FROM governance_audit_log WHERE target = 'target' AND action = 'BAN'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(audit_count, 2, "re-ban after expiry must be audited");

    // 有効な期間付き BAN を無期限化（duration_days=null）すると ban_until が
    // NULL になり、監査行が1件増える（同一内容の無期限再送はスキップされる）。
    db.execute(
        "UPDATE users SET ban_until = datetime('now', '+1 day') WHERE user_hash = 'target'",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "escalate to indefinite"}),
        )
        .await,
        StatusCode::OK
    );
    let until: Option<String> = db
        .query("SELECT ban_until FROM users WHERE user_hash = 'target'", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert!(until.is_none(), "timed ban must be escalated to indefinite");
    let audit_count: i64 = db
        .query(
            "SELECT COUNT(*) FROM governance_audit_log WHERE target = 'target' AND action = 'BAN'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(audit_count, 3, "escalation to indefinite must be audited");

    // 同一内容の無期限再送は冪等で、監査行が増えないこと。
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "duplicate indefinite"}),
        )
        .await,
        StatusCode::OK
    );
    let audit_count: i64 = db
        .query(
            "SELECT COUNT(*) FROM governance_audit_log WHERE target = 'target' AND action = 'BAN'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(
        audit_count, 3,
        "duplicate indefinite ban must not add audit"
    );
}

/// BAN 期限: 期限切れは is_banned=TRUE のままだが API 利用は妨げない。
#[tokio::test]
async fn test_expired_ban_does_not_block_user() {
    assert_eq!(
        vote_status_with_ban_deadline(Some("-1 day")).await,
        StatusCode::OK,
        "期限切れ BAN は判定上のみ解除される"
    );
}

/// BAN 期限: 未来の ban_until は従来どおり 403 で拒否される。
#[tokio::test]
async fn test_future_ban_until_blocks_user() {
    assert_eq!(
        vote_status_with_ban_deadline(Some("+1 day")).await,
        StatusCode::FORBIDDEN,
        "未来の ban_until を持つ BAN は有効"
    );
}

/// BAN 期限: ban_until=NULL（無期限）の BAN は今も 403（回帰）。
#[tokio::test]
async fn test_indefinite_ban_still_blocks_user() {
    assert_eq!(
        vote_status_with_ban_deadline(None).await,
        StatusCode::FORBIDDEN,
        "ban_until=NULL は無期限 BAN として扱われる"
    );
}

/// BAN 期限: UNBAN で ban_until が NULL に戻る。
#[tokio::test]
async fn test_unban_clears_ban_until() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('target')", ())
        .await
        .unwrap();

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/ban",
            "operator",
            json!({"reason": "timed ban", "duration_days": 30}),
        )
        .await,
        StatusCode::OK
    );
    let mut rows = db
        .query("SELECT ban_until FROM users WHERE user_hash = 'target'", ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let before: Option<String> = row.get(0).unwrap();
    assert!(before.is_some(), "BAN 時に ban_until が設定される");

    assert_eq!(
        send_mod_action(
            &app,
            "/mod/operators/target/unban",
            "operator",
            json!({"reason": "appeal accepted"}),
        )
        .await,
        StatusCode::OK
    );
    let mut rows = db
        .query(
            "SELECT is_banned, banned_at, ban_until FROM users WHERE user_hash = 'target'",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let banned: bool = row.get(0).unwrap();
    let banned_at: Option<String> = row.get(1).unwrap();
    let ban_until: Option<String> = row.get(2).unwrap();
    assert!(!banned);
    assert!(banned_at.is_none());
    assert!(ban_until.is_none(), "UNBAN で ban_until もクリアされる");
}

// ---- BAN 済み Juror の票を定足数集計から除外する（敵対的レビュー指摘の修正） ----

#[derive(Debug)]
struct ConclusionOutcome {
    status: String,
    reason: String,
    stored_votes: i64,
}

/// 投票後に Juror を BAN して確定させ、結果・監査理由・保存済み票数を返す。
/// `ban_until_modifier`: None = 無期限 BAN, "+1 day" = 有効な期限付き, "-1 day" = 期限切れ。
async fn conclude_after_banning_juror(
    vote_results: &[&str],
    banned_index: usize,
    ban_until_modifier: Option<&str>,
) -> ConclusionOutcome {
    let (app, db) = setup_mod_app().await;
    let mut jurors = Vec::new();
    for result in vote_results {
        let (juror, key) = insert_juror(&db).await;
        assert_eq!(
            send_signed_vote(&app, 1, result, &juror, &key).await,
            StatusCode::OK,
            "vote must be accepted before the juror is banned"
        );
        jurors.push(juror);
    }

    let banned = &jurors[banned_index];
    match ban_until_modifier {
        Some(modifier) => {
            db.execute(
                "UPDATE users SET is_banned = TRUE, ban_until = datetime('now', ?) WHERE user_hash = ?",
                [modifier.to_string(), banned.clone()],
            )
            .await
            .unwrap();
        }
        None => {
            db.execute(
                "UPDATE users SET is_banned = TRUE, ban_until = NULL WHERE user_hash = ?",
                [banned.clone()],
            )
            .await
            .unwrap();
        }
    }

    force_conclude(&db, 1).await;

    let mut rows = db
        .query(
            "SELECT reason FROM content_audit_log
             WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'
             ORDER BY log_id DESC LIMIT 1",
            (),
        )
        .await
        .unwrap();
    let reason: String = rows.next().await.unwrap().unwrap().get(0).unwrap();

    let mut rows = db
        .query(
            "SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'",
            (),
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();

    let mut rows = db
        .query("SELECT COUNT(*) FROM votes WHERE report_id = 1", ())
        .await
        .unwrap();
    let stored_votes: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();

    ConclusionOutcome {
        status,
        reason,
        stored_votes,
    }
}

#[tokio::test]
async fn test_vote_after_ban_excluded_from_conclusion_tally() {
    // 投票後に無期限 BAN された Juror の票は集計から除外される。
    // BAN 前なら 3票（Reject 2 > Approve 1）で Rejected になるが、
    // 除外後は 2票で定足数未達 → Approved に復帰する。
    let outcome = conclude_after_banning_juror(&["Approve", "Reject", "Reject"], 1, None).await;
    assert_eq!(outcome.stored_votes, 3, "票自体は DB に保存されていること");
    assert_eq!(
        outcome.status, "Approved",
        "BAN 済み票を除くと定足数未達になること"
    );
    assert!(
        outcome.reason.contains("quorum not met: 2 votes (need 3)"),
        "BAN 済み票が集計から除外されていること: {}",
        outcome.reason
    );
}

#[tokio::test]
async fn test_three_votes_with_one_banned_fails_quorum() {
    // 3票中1票が有効期限内の BAN（未来の ban_until）→ 実効2票で定足数未達。
    let outcome =
        conclude_after_banning_juror(&["Reject", "Reject", "Reject"], 2, Some("+1 day")).await;
    assert_eq!(outcome.stored_votes, 3, "3票とも保存されていること");
    assert_eq!(
        outcome.status, "Approved",
        "定足数未達なら Approved に復帰すること"
    );
    assert!(
        outcome.reason.contains("quorum not met: 2 votes (need 3)"),
        "有効な期限付き BAN も除外されること: {}",
        outcome.reason
    );
}

#[tokio::test]
async fn test_expired_ban_vote_still_counted_in_conclusion() {
    // ban_until が過去の BAN は判定上解除済み → 3票すべて集計され Rejected。
    let outcome =
        conclude_after_banning_juror(&["Reject", "Reject", "Reject"], 0, Some("-1 day")).await;
    assert_eq!(outcome.stored_votes, 3);
    assert_eq!(
        outcome.status, "Rejected",
        "期限切れ BAN の票は引き続き集計されること"
    );
    assert!(
        outcome.reason.contains("3 Reject"),
        "全3票が集計されていること: {}",
        outcome.reason
    );
    assert!(
        !outcome.reason.contains("quorum not met"),
        "期限切れ BAN で定足数未達になってはいけない: {}",
        outcome.reason
    );
}

#[tokio::test]
async fn test_mod_stats_quorum_excludes_banned_juror_votes() {
    // /mod/stats の定足数判定も process_report_conclusion と同じ基準に揃える。
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    let mut jurors = Vec::new();
    for _ in 0..3 {
        let (juror, key) = insert_juror(&db).await;
        assert_eq!(
            send_signed_vote(&app, 1, "Reject", &juror, &key).await,
            StatusCode::OK
        );
        jurors.push(juror);
    }
    db.execute(
        "UPDATE users SET is_banned = TRUE, ban_until = NULL WHERE user_hash = ?",
        [jurors[0].clone()],
    )
    .await
    .unwrap();
    // 月次集計は concluded_at を見るため、確定済みとしてマークする。
    db.execute(
        "UPDATE reports SET concluded_at = '2026-01-01 00:00:00' WHERE report_id = 1",
        (),
    )
    .await
    .unwrap();

    let response = send_mod_stats_request(&app, Some("operator")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let stats: ModStatsResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(stats.totals.concluded, 1);
    assert_eq!(
        stats.totals.quorum_not_met, 1,
        "BAN 済み票を除いた2票は定足数未達として集計されること"
    );
}

#[tokio::test]
async fn test_unpin_records_decision_with_audit() {
    let (app_no_op, _) = setup_mod_app().await;
    assert_eq!(
        send_mod_action(
            &app_no_op,
            "/mod/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T/unpin",
            "operator",
            json!({"reason": "concluded illegal content"}),
        )
        .await,
        StatusCode::FORBIDDEN
    );

    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T/unpin",
            "operator",
            json!({"reason": "concluded illegal content"}),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/content/not-a-cid/unpin",
            "operator",
            json!({"reason": "bad cid"}),
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_mod_action(
            &app,
            "/mod/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111k/unpin",
            "operator",
            json!({"reason": "missing"}),
        )
        .await,
        StatusCode::NOT_FOUND
    );

    let mut rows = db
        .query(
            "SELECT action, target, actor_hash, reason FROM governance_audit_log",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let action: String = row.get(0).unwrap();
    let target: String = row.get(1).unwrap();
    let actor: String = row.get(2).unwrap();
    let reason: String = row.get(3).unwrap();
    assert_eq!(action, "UNPIN");
    assert_eq!(target, "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T");
    assert_eq!(actor, "operator");
    assert_eq!(reason, "concluded illegal content");
}
