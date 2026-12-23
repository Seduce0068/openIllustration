use super::*;

/// ADR-0002: ログアウトしたセッションJWTは以後のAPIで拒否される。
#[tokio::test]
async fn test_logout_revokes_session() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let token = body["token"].as_str().unwrap().to_string();

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/logout")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // 失効 sid が DB へ永続化される（再起動後も失効が維持される）。
    let mut rows = db
        .query("SELECT sid FROM revoked_sessions", ())
        .await
        .unwrap();
    assert!(rows.next().await.unwrap().is_some());

    let response = app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // R2-REMOTE-REVOKE: 失効判定は DB 正本。メモリが空の第2 AppState（同一 DB）でも
    // 同じ JWT は 401 になる（他インスタンスの logout が即時に反映される）。
    let second_state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: false,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: None,
        // メモリは意図的に空。DB の revoked_sessions だけに失効が残っている。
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
    let second_app = crate::build_router(second_state);
    let response = second_app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// R2-SERVER: 失効済み sub の JWT は /auth/logout でも 401 となり、
/// sid の失効書き込みを行わない（sid 側の冪等性は従来どおり維持）。
#[tokio::test]
async fn test_logout_rejects_revoked_sub() {
    let (app, db) = setup_app_with_db().await;
    let sid = "logout-revoked-sub-sid";
    let claims = Claims {
        sub: "test_user".to_string(),
        exp: 10000000000,
        sid: Some(sid.to_string()),
        iat: None,
    };
    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(TEST_JWT_SECRET.as_ref()).unwrap(),
    )
    .unwrap();
    // iat=None は 0 として扱われるため、閾値 1 で確実に失効と判定される。
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('test_user', 1)",
        (),
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/logout")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let mut rows = db
        .query(
            "SELECT 1 FROM revoked_sessions WHERE sid = ?",
            [sid.to_string()],
        )
        .await
        .unwrap();
    assert!(
        rows.next().await.unwrap().is_none(),
        "revoked sub must not write a sid on logout"
    );
}

/// R1-18: ログアウト時に refresh_token Cookie を Max-Age=0 で削除する。
/// DB 側のファミリ失効だけではブラウザに 30 日残ってしまう。
#[tokio::test]
async fn test_logout_clears_refresh_cookie() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    const SENT_REFRESH: &str = "sent_refresh_token_must_not_be_echoed";

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/logout")
                .header("authorization", format!("Bearer {token}"))
                .header(header::COOKIE, format!("refresh_token={SENT_REFRESH}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();
    let deletion = cookies
        .iter()
        .find(|cookie| cookie.starts_with("refresh_token="))
        .expect("logout must set a refresh_token deletion cookie");
    assert!(
        deletion.starts_with("refresh_token=;"),
        "deletion cookie must have an empty value: {deletion}"
    );
    assert!(deletion.contains("Path=/auth;"), "{deletion}");
    assert!(deletion.contains("HttpOnly"), "{deletion}");
    assert!(deletion.contains("SameSite=Strict"), "{deletion}");
    assert!(deletion.contains("Max-Age=0"), "{deletion}");
    assert!(
        !deletion.contains(SENT_REFRESH),
        "the presented token must not be echoed: {deletion}"
    );
    // R2-SESSION-COOKIE: session Cookie は発行されないため logout の削除対象に含まない。
    assert!(
        cookies.iter().all(|cookie| !cookie.starts_with("session=")),
        "logout must not set a session cookie: {cookies:?}"
    );

    let body = to_bytes(response.into_body(), 64).await.unwrap();
    assert_eq!(body.as_ref(), b"true", "既存の Json(true) 本文を維持する");
}

/// R2: OIDC 構成の `cookie_secure` が削除 Cookie の Secure 属性を決める。
/// 発行側 refresh_cookie と同じ設定を単一ソースとして共有することを検証する。
#[tokio::test]
async fn test_logout_deletion_cookie_follows_oidc_cookie_secure() {
    for cookie_secure in [false, true] {
        let (app, _oidc, _mock, _db) = setup_app_with_oidc_age_policy_and_cookie_secure(
            common::age::AgePolicy::default(),
            cookie_secure,
        )
        .await;
        let token = generate_token(TEST_JWT_SECRET, "test_user").await;
        let response = app
            .oneshot(with_peer(
                Request::post("/auth/logout")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with("refresh_token="))
            .expect("logout must set a refresh_token deletion cookie")
            .to_owned();
        assert_eq!(
            cookie.contains("; Secure"),
            cookie_secure,
            "cookie_secure={cookie_secure}: {cookie}"
        );
    }
}

/// R2: OIDC 未構成（mock 認証）では env に関わらず cookie_secure 既定 true を使い、
/// 削除 Cookie に Secure を付与する（fail-closed / 直接 env 再読込の廃止）。
#[tokio::test]
async fn test_logout_deletion_cookie_secure_by_default_without_oidc() {
    // 旧実装はこの env を直接読んでいたが、OIDC 未構成では無視される。
    let (_env_guard, previous) = lock_env_and_read("OIDC_COOKIE_SECURE").await;
    test_set_env("OIDC_COOKIE_SECURE", "0");
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/logout")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("refresh_token="))
        .expect("logout must set a refresh_token deletion cookie")
        .to_owned();
    assert!(
        cookie.contains("; Secure"),
        "default must be fail-closed: {cookie}"
    );

    match previous {
        Some(value) => test_set_env("OIDC_COOKIE_SECURE", &value),
        None => test_remove_env("OIDC_COOKIE_SECURE"),
    }
}

/// sid を持たないトークンのログアウトは 200 で受け付けるが、失効対象がなくセッションは有効のまま
#[tokio::test]
async fn test_logout_without_sid_keeps_session() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/logout")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a token without sid has nothing to revoke"
    );
}

/// OIDC 未構成の back-channel logout は 501
#[tokio::test]
async fn test_backchannel_logout_requires_oidc_configuration() {
    let app = setup_app().await;

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("logout_token=anything"))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("OIDC is not configured"),
        "client must receive the configuration rejection: {text}"
    );
}

/// 未知の state でのコールバックは 400
#[tokio::test]
async fn test_oidc_callback_rejects_unknown_state() {
    let (app, _oidc, _mock, _db) = setup_app_with_oidc().await;

    let response = app
        .oneshot(with_peer(
            Request::get("/auth/oidc/callback?code=test-code&state=unknown-state")
                .header(header::COOKIE, "oidc_state=unknown-state")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("invalid or expired state"),
        "client must receive the state rejection: {text}"
    );
}

/// OIDC 未構成の callback は 501
#[tokio::test]
async fn test_oidc_callback_requires_oidc_configuration() {
    let app = setup_app().await;

    let response = app
        .oneshot(with_peer(
            Request::get("/auth/oidc/callback?code=test-code&state=some-state")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("OIDC is not configured"),
        "client must receive the configuration rejection: {text}"
    );
}

/// OIDC 未構成の start は 501
#[tokio::test]
async fn test_oidc_start_requires_oidc_configuration() {
    let app = setup_app().await;

    let response = app
        .oneshot(with_peer(
            Request::get("/auth/oidc/start")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("OIDC is not configured"),
        "client must receive the configuration rejection: {text}"
    );
}

/// 不正な logout token は 401 で拒否される
#[tokio::test]
async fn test_backchannel_logout_rejects_invalid_token() {
    let (app, _oidc, _mock, _db) = setup_app_with_oidc().await;

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("logout_token=not-a-jwt"))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// ADR-0002: events 欠落 / sid と sub の両方欠落の logout token は拒否される。
#[tokio::test]
async fn test_backchannel_logout_rejects_malformed_claims() {
    let (app, _oidc, mock, _db) = setup_app_with_oidc().await;

    let cases = [
        ("missing_events", json!({"sid": "some-sid"})),
        (
            "missing_sid_and_sub",
            json!({"events": {"http://schemas.openid.net/event/backchannel-logout": {}}}),
        ),
        // R2-AUTHZ: 仕様上 sub は任意だが、本システムは refresh 失効を sub に
        // 依存するため sid-only の logout token を 401 で拒否する。
        (
            "sid_only_without_sub",
            json!({
                "sid": "some-sid",
                "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
            }),
        ),
        (
            "non_empty_events",
            json!({
                "sid": "some-sid",
                "events": {"http://schemas.openid.net/event/backchannel-logout": {"foo": "bar"}},
            }),
        ),
        (
            "events_not_an_object",
            json!({
                "sid": "some-sid",
                "events": "http://schemas.openid.net/event/backchannel-logout",
            }),
        ),
        (
            "nonce_present",
            json!({
                "sid": "some-sid",
                "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
                "nonce": "some-nonce",
            }),
        ),
        (
            "nonce_present_as_number",
            json!({
                "sid": "some-sid",
                "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
                "nonce": 42,
            }),
        ),
    ];
    for (name, extra) in cases {
        let logout_token = mock.logout_token_with_claims(extra);
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/auth/backchannel-logout")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("logout_token={logout_token}")))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "case={name}");
    }

    // 専用ヘルパーが生成する sid-only トークン（sub 無し）も401で拒否する。
    let logout_token = mock.logout_token("sid-only");
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// ADR-0002: back-channel logout で sid を失効させる。
#[tokio::test]
async fn test_backchannel_logout_revokes_session() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let token = body["token"].as_str().unwrap().to_string();

    let claims = jsonwebtoken::decode::<common::Claims>(
        &token,
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let sid = claims.sid.expect("session id");
    // R2-AUTHZ: sub 無しの sid-only logout token は拒否されるため、
    // セッション失効の回帰では sid と sub の両方を付与する。
    let logout_token = mock.logout_token_for_sid_and_sub(&sid, &claims.sub);

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // back-channel logout も DB へ永続化する。
    let mut rows = db
        .query("SELECT sid FROM revoked_sessions WHERE sid = ?", [sid])
        .await
        .unwrap();
    assert!(rows.next().await.unwrap().is_some());

    let response = app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// back-channel logout: sub 指定時は当該ユーザーの既存セッションを失効させる。
#[tokio::test]
async fn test_backchannel_logout_revokes_sessions_for_sub() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let token = body["token"].as_str().unwrap().to_string();

    let claims = jsonwebtoken::decode::<common::Claims>(
        &token,
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let logout_token = mock.logout_token_for_sub(&claims.sub);

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// back-channel logout: sub 失効後も再認証すれば新しいセッションを利用できる。
#[tokio::test]
async fn test_backchannel_logout_for_sub_allows_reauthentication() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let old_token = body["token"].as_str().unwrap().to_string();

    let claims = jsonwebtoken::decode::<common::Claims>(
        &old_token,
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let logout_token = mock.logout_token_for_sub(&claims.sub);

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // 失効閾値は DB にも永続化される。
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM revoked_subs WHERE sub = ?",
            [claims.sub.clone()],
        )
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1, "revocation must be persisted");

    // R2-AUTH item1 回帰: refresh token 発行をトリガで失敗させ、発行失敗時に
    // 旧閾値が DB から消えない（旧 JWT が復活しない）ことを固定する。
    // 旧順序（DB 削除 → 発行）ではここで count が 0 になり失敗する。
    db.execute(
        "CREATE TRIGGER fail_refresh_issue BEFORE INSERT ON refresh_tokens
         BEGIN SELECT RAISE(ABORT, 'injected refresh issuance failure'); END",
        (),
    )
    .await
    .unwrap();

    let start = app
        .clone()
        .oneshot(with_peer(
            Request::get("/auth/oidc/start")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::OK);
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(start.into_body(), 4096).await.unwrap()).unwrap();
    let failed_state = started["state"].as_str().unwrap().to_string();
    let failed_nonce = oidc.pending_nonce(&failed_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(failed_nonce);
    let failed = app
        .clone()
        .oneshot(with_peer(
            Request::get(format!(
                "/auth/oidc/callback?code=test-code&state={failed_state}"
            ))
            .header(header::COOKIE, format!("oidc_state={failed_state}"))
            .body(Body::empty())
            .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(
        failed.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "injected refresh-token issuance failure must fail the callback"
    );
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM revoked_subs WHERE sub = ?",
            [claims.sub.clone()],
        )
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 1,
        "issuance failure must keep the old revocation threshold in DB"
    );

    db.execute("DROP TRIGGER fail_refresh_issue", ())
        .await
        .unwrap();

    let new_body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let new_token = new_body["token"].as_str().unwrap().to_string();

    let response = app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM revoked_subs WHERE sub = ?",
            [claims.sub.clone()],
        )
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 0,
        "re-authentication must clear the persisted threshold"
    );
}

/// back-channel logout: sid と sub の両方が指定された場合も既存セッションを失効させる。
#[tokio::test]
async fn test_backchannel_logout_revokes_session_with_sid_and_sub() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let token = body["token"].as_str().unwrap().to_string();

    let claims = jsonwebtoken::decode::<common::Claims>(
        &token,
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let sid = claims
        .sid
        .clone()
        .expect("OIDC-issued token should have sid");
    let logout_token = mock.logout_token_for_sid_and_sub(&sid, &claims.sub);

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// R2-LOGOUT-TOKEN: 同一 logout token の再送は revoked_at を変えず、再認証セッションを維持する。
#[tokio::test]
async fn test_backchannel_logout_replay_keeps_revoked_at_and_reauthenticated_session() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let token = body["token"].as_str().unwrap().to_string();
    let claims = jsonwebtoken::decode::<common::Claims>(
        &token,
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let issued_at = chrono::Utc::now().timestamp() as usize;
    let logout_token = mock.logout_token_for_sub_with_times(&claims.sub, issued_at, None);

    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/auth/backchannel-logout")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("logout_token={logout_token}")))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    let read_revoked_at = || async {
        let mut rows = db
            .query(
                "SELECT revoked_at FROM revoked_subs WHERE sub = ?",
                [claims.sub.clone()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap()
    };
    let first_threshold = read_revoked_at().await;
    assert_eq!(first_threshold, issued_at as i64);

    let new_body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let new_token = new_body["token"].as_str().unwrap().to_string();
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(read_revoked_at().await, first_threshold);

    let response = app
        .oneshot(with_peer(
            Request::get("/content")
                .header("authorization", format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// R2-LOGOUT-TOKEN: 未来の iat / nbf を持つ logout token は401で拒否する。
#[tokio::test]
async fn test_backchannel_logout_rejects_future_iat_and_nbf() {
    let (app, _oidc, mock, _db) = setup_app_with_oidc().await;
    let now = chrono::Utc::now().timestamp() as usize;
    for logout_token in [
        mock.logout_token_for_sub_with_times("future-iat", now + 600, None),
        mock.logout_token_for_sub_with_times("future-nbf", now, Some(now + 600)),
    ] {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/auth/backchannel-logout")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("logout_token={logout_token}")))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}

/// R2-LOGOUT-TOKEN: 古い iat の再送は DB の失効閾値を前進させない。
#[tokio::test]
async fn test_backchannel_logout_stale_iat_does_not_advance_threshold() {
    let (app, _oidc, mock, db) = setup_app_with_oidc().await;
    let now = chrono::Utc::now().timestamp() as usize;
    let fresh = mock.logout_token_for_sub_with_times("stale-sub", now, None);
    let stale = mock.logout_token_for_sub_with_times("stale-sub", now - 120, None);
    for logout_token in [fresh, stale] {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/auth/backchannel-logout")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("logout_token={logout_token}")))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = 'stale-sub'",
            (),
        )
        .await
        .unwrap();
    let threshold: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(threshold, now as i64);
}

/// JPYC: EVM アドレスの大小文字は区別せず、混在ケースも小文字化して照合する。
#[test]
fn test_eth_address_normalization_is_case_insensitive() {
    let lower = "0x52908400098527886e0f7030069857d2e4169ee7";
    let mixed = "0x52908400098527886E0F7030069857D2E4169EE7";
    assert!(crate::payments::is_valid_eth_address(lower));
    assert!(crate::payments::is_valid_eth_address(mixed));
    assert_eq!(
        crate::payments::normalize_address(mixed),
        crate::payments::normalize_address(lower)
    );
    // 0x プレフィックス無し／長さ違いは拒否
    assert!(!crate::payments::is_valid_eth_address(
        "52908400098527886e0f7030069857d2e4169ee7"
    ));
    assert!(!crate::payments::is_valid_eth_address("0x1234"));
    // 全ゼロは回収不能な送金先なので拒否する。
    assert!(!crate::payments::is_valid_eth_address(
        "0x0000000000000000000000000000000000000000"
    ));
}
