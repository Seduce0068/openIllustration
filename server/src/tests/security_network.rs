use super::*;

/// SEC-01: 全レスポンス（エラー含む）へセキュリティヘッダを付与する。
#[tokio::test]
async fn test_security_headers_on_error_response() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::get("/content").body(Body::empty()).unwrap(),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_security_headers(&response);
}

/// SEC-01: CORS プリフライト（OPTIONS）にもセキュリティヘッダを付与する。
/// CorsLayer は OPTIONS を短絡して内側のミドルウェアを通さないため、
/// 外側の security_headers が無いとヘッダが欠落する。
#[tokio::test]
async fn test_security_headers_on_cors_preflight() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::options("/auth/login")
                .header(header::ORIGIN, "http://localhost:8080")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    // tower-http のプリフライトは内側を通らず短絡する（200 または 204）。
    assert!(
        response.status().is_success(),
        "preflight must be short-circuited by CorsLayer: {}",
        response.status()
    );
    assert_security_headers(&response);
}

/// CORS: `remove_favorite` は DELETE ルート。クロスオリジンのプリフライトで
/// DELETE が許可され、許可メソッド一覧に含まれることを検証する。
#[tokio::test]
async fn test_cors_preflight_allows_delete() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::options("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g/favorite")
                .header(header::ORIGIN, "http://localhost:8080")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "DELETE")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "DELETE preflight must be short-circuited by CorsLayer: {}",
        response.status()
    );
    let allow_methods = response
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_METHODS)
        .expect("preflight must advertise allowed methods")
        .to_str()
        .unwrap();
    assert!(
        allow_methods.contains("DELETE"),
        "allowed methods must include DELETE: {allow_methods}"
    );
    assert!(allow_methods.contains("GET"), "{allow_methods}");
    assert!(allow_methods.contains("POST"), "{allow_methods}");
    assert!(
        !allow_methods.contains("PUT") && !allow_methods.contains("PATCH"),
        "only GET/POST/DELETE must be allowed: {allow_methods}"
    );
}

/// R2-SERVER: クロスオリジンの通常レスポンスで x-request-id が露出され、
/// JS から相関 ID を読めることを検証する（許可オリジンは明示リストのまま）。
#[tokio::test]
async fn test_cors_exposes_request_id_header() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::get("/health")
                .header(header::ORIGIN, "http://localhost:8080")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let exposed = response
        .headers()
        .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .expect("cross-origin response must expose x-request-id")
        .to_str()
        .unwrap();
    assert!(
        exposed
            .split(',')
            .any(|name| name.trim().eq_ignore_ascii_case("x-request-id")),
        "unexpected Access-Control-Expose-Headers: {exposed}"
    );
    assert!(
        response.headers().contains_key("x-request-id"),
        "exposed header must actually be present"
    );
}

/// SEC-01: レート制限の 429 レスポンスにもセキュリティヘッダを付与する。
#[tokio::test]
async fn test_security_headers_on_rate_limited_response() {
    let state = rate_limit_test_state(1).await;
    let app = build_router(state);
    let peer = test_ipv6_peer();
    let request = || {
        with_peer(
            Request::get("/no-such-path").body(Body::empty()).unwrap(),
            peer,
        )
    };
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let response = app.oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_security_headers(&response);
}

/// SEC-01: IPFS ゲートウェイ未設定の 500 レスポンスにもセキュリティヘッダを付与する。
#[tokio::test]
async fn test_security_headers_on_internal_error_response() {
    let (app, db) = setup_app_with_options(Vec::new(), Duration::from_secs(1), true).await;
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T', 'Illustration', 'test_user', 'unused', 'Approved');",
        (),
    )
    .await
    .unwrap();
    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T")
                .header(
                    "authorization",
                    format!("Bearer {}", generate_token(TEST_JWT_SECRET, "tester").await),
                )
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_security_headers(&response);
}

/// SEC-01: 本文なしの 204 レスポンスにもセキュリティヘッダを付与する。
#[tokio::test]
async fn test_security_headers_on_no_content_response() {
    let app = setup_app().await;
    let response = app
        .oneshot(client_event_request(Body::from(
            r#"{"event":"neutralized_url"}"#,
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_security_headers(&response);
}

// ---- リクエスト相関 ID（x-request-id）----

/// OBS-01: 全レスポンスへ x-request-id が付与され、リクエストごとに異なる v4 UUID になる。
#[tokio::test]
async fn test_request_id_header_is_unique_uuid() {
    let app = setup_app().await;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..3 {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::get("/health").body(Body::empty()).unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let raw = response
            .headers()
            .get("x-request-id")
            .expect("every response must carry x-request-id")
            .to_str()
            .unwrap();
        let id = uuid::Uuid::parse_str(raw).expect("x-request-id must be a UUID");
        assert_eq!(id.get_version_num(), 4, "x-request-id must be v4");
        assert_eq!(id.to_string(), raw, "x-request-id must be a canonical UUID");
        assert!(seen.insert(id), "x-request-id must differ per request");
    }
    assert_eq!(seen.len(), 3);
}

/// OBS-01: エラー応答・CORS プリフライトにも x-request-id が付き、
/// 既存のセキュリティヘッダが壊れていないことを検証する。
#[tokio::test]
async fn test_request_id_header_on_error_and_preflight_responses() {
    let app = setup_app().await;

    // 公開 IPv4 は IP ゲートで 403 に短絡する。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/content").body(Body::empty()).unwrap(),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(
        response.headers().contains_key("x-request-id"),
        "403 response must carry x-request-id"
    );
    assert_security_headers(&response);

    // OPTIONS は CorsLayer で短絡するが、相関 ID とセキュリティヘッダは付与される。
    let response = app
        .oneshot(with_peer(
            Request::options("/auth/login")
                .header(header::ORIGIN, "http://localhost:8080")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "preflight must be short-circuited by CorsLayer: {}",
        response.status()
    );
    assert!(
        response.headers().contains_key("x-request-id"),
        "preflight response must carry x-request-id"
    );
    assert_security_headers(&response);
}

/// OBS-02: 生成した ID がリクエスト extensions にも格納される。
#[tokio::test]
async fn test_request_id_stored_in_request_extensions() {
    async fn echo_request_id(
        axum::extract::Extension(crate::RequestId(id)): axum::extract::Extension<crate::RequestId>,
    ) -> String {
        id.to_string()
    }

    let app = Router::new()
        .route("/echo-id", axum::routing::get(echo_request_id))
        .layer(axum::middleware::from_fn(crate::request_id_and_access_log));

    let response = app
        .oneshot(Request::get("/echo-id").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let header_id = response
        .headers()
        .get("x-request-id")
        .expect("x-request-id must be present")
        .to_str()
        .unwrap()
        .to_owned();
    let body = to_bytes(response.into_body(), 64).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&body), header_id);
}

/// SEC-01: パブリック IPv4 は 403
#[tokio::test]
async fn test_ipv4_public_address_forbidden() {
    let _env_guard = ENV_LOCK.lock().await;
    test_remove_env("ALLOW_IPV4_LOCALHOST");
    let app = setup_app().await;
    let req = with_peer(
        Request::get("/health").body(Body::empty()).unwrap(),
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)),
    );
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // ADR-0013 P3: /metrics のみ IPv4 監視ネットワークからスクレイプ可能。
    // /health は 403 のまま（上のアサーション）で、除去対象が /metrics だけであることを固定する。
    let app = setup_app().await;
    let metrics = app
        .oneshot(with_peer(
            Request::get("/metrics").body(Body::empty()).unwrap(),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)),
        ))
        .await
        .unwrap();
    assert_eq!(
        metrics.status(),
        StatusCode::OK,
        "/metrics must remain scrapeable from IPv4 monitoring network"
    );
}

/// NET-02: クライアント注入の X-Forwarded-For では IPv4 拒否を迂回できない。
/// `TRUSTED_PROXY_CIDRS` 未設定時はピアアドレスのみを判定に使う。
#[tokio::test]
async fn test_spoofed_forwarded_header_cannot_bypass_ipv4_gate() {
    let app = setup_app().await;
    let mut req = Request::get("/health").body(Body::empty()).unwrap();
    req.headers_mut().insert(
        "x-forwarded-for",
        "2001:db8::1".parse::<HeaderValue>().unwrap(),
    );
    let req = with_peer(req, IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)));
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// NET-02: IPv4-mapped IPv6（dual-stack での IPv4 ピア表現）も IPv4 として拒否する
#[tokio::test]
async fn test_ipv4_mapped_peer_is_rejected() {
    let app = setup_app().await;
    let req = with_peer(
        Request::get("/health").body(Body::empty()).unwrap(),
        "::ffff:203.0.113.1".parse().unwrap(),
    );
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// NET-02: 追記型 XFF では最左端ではなく最右端の非信頼 IP を採用する。
/// 先頭の IPv6（クライアント偽装可能）を採用する回帰では IPv4 クライアントが
/// 許可されてしまうため、先頭 IPv6・実クライアント IPv4・末尾ピアの順で
/// 403 を検証する。
#[tokio::test]
async fn test_trusted_proxy_append_style_xff_uses_rightmost_untrusted_client() {
    let app = trusted_network_app();
    let mut req = Request::get("/no-such-path").body(Body::empty()).unwrap();
    req.headers_mut().insert(
        "x-forwarded-for",
        format!("2001:db8::1234, 203.0.113.5, {RATE_LIMIT_PROXY}")
            .parse::<HeaderValue>()
            .unwrap(),
    );
    let response = app.oneshot(with_peer(req, RATE_LIMIT_PROXY)).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// NET-02: 上書き型 XFF（末尾がピアでない）は従来どおり末尾を採用する。
#[tokio::test]
async fn test_trusted_proxy_overwrite_style_xff_uses_last_entry() {
    let app = trusted_network_app();
    let mut req = Request::get("/no-such-path").body(Body::empty()).unwrap();
    req.headers_mut().insert(
        "x-forwarded-for",
        "203.0.113.5, 2001:db8::1234"
            .parse::<HeaderValue>()
            .unwrap(),
    );
    let response = app.oneshot(with_peer(req, RATE_LIMIT_PROXY)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// NET-02: 信頼プロキシ未設定時は複数値の XFF 全体を無視する。
#[tokio::test]
async fn test_untrusted_proxy_ignores_multi_value_xff() {
    let app = untrusted_network_app();
    let mut req = Request::get("/no-such-path").body(Body::empty()).unwrap();
    req.headers_mut().insert(
        "x-forwarded-for",
        format!("203.0.113.1, 2001:db8::2, {RATE_LIMIT_PROXY}")
            .parse::<HeaderValue>()
            .unwrap(),
    );
    let response = app
        .oneshot(with_peer(req, RATE_LIMIT_UNTRUSTED_PEER))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// SEC-01: IPv4-compatible IPv6（`::a.b.c.d`）は IPv4 として拒否する。
#[tokio::test]
async fn test_ipv4_compatible_peer_is_rejected() {
    let app = setup_app().await;
    let req = with_peer(
        Request::get("/health").body(Body::empty()).unwrap(),
        "::192.0.2.1".parse().unwrap(),
    );
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// SEC-01: 信頼プロキシ経由の XFF に IPv4-compatible 形式が入っても拒否する。
#[tokio::test]
async fn test_ipv4_compatible_forwarded_client_is_rejected() {
    let app = trusted_network_app();
    let mut req = Request::get("/no-such-path").body(Body::empty()).unwrap();
    req.headers_mut().insert(
        "x-forwarded-for",
        "::192.0.2.1".parse::<HeaderValue>().unwrap(),
    );
    let response = app.oneshot(with_peer(req, RATE_LIMIT_PROXY)).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_ipv6_address_allowed() {
    let app = setup_app().await;
    let req = with_peer(
        Request::get("/health").body(Body::empty()).unwrap(),
        "2001:db8::1".parse().unwrap(),
    );
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// SEC-03: ALLOWED_ORIGINS 未設定時は開発用オリジンのみ許可
#[test]
fn test_allowed_origins_defaults_to_dev_origins() {
    let origins = allowed_origins(None, true);
    assert_eq!(origins.len(), 3);
}

/// SEC-03: 本番相当（mock 無効）で未設定なら全オリジン拒否（fail-closed）
#[test]
fn test_allowed_origins_without_mock_or_config_rejects_all() {
    let origins = allowed_origins(None, false);
    assert!(
        origins.is_empty(),
        "unset ALLOWED_ORIGINS with mock auth disabled must reject every origin"
    );
}

/// SEC-03: ALLOWED_ORIGINS がカンマ区切りで反映される
#[test]
fn test_allowed_origins_parses_env_value() {
    let origins = allowed_origins(Some("https://example.com, https://app.example.com"), true);
    assert_eq!(origins.len(), 2);
    assert!(origins.iter().any(|o| o == "https://app.example.com"));
}

/// SEC-03: 不正なエントリは無視する（制御文字はヘッダ値にできない）
#[test]
fn test_allowed_origins_ignores_invalid_entries() {
    let origins = allowed_origins(Some("bad\norigin, https://ok.example.com"), true);
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0], "https://ok.example.com");
}

/// SEC-03: scheme のないエントリは無視する（ブラウザの Origin と一致しないため）
#[test]
fn test_allowed_origins_requires_scheme() {
    let origins = allowed_origins(Some("localhost:8080, https://ok.example.com, null"), true);
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0], "https://ok.example.com");
    assert!(
        origins.iter().all(|origin| origin != "null"),
        "`null` must never enter ALLOWED_ORIGINS"
    );
}

/// SEC-03: 末尾スラッシュはブラウザが送らないため除去する
#[test]
fn test_allowed_origins_trims_trailing_slash() {
    let origins = allowed_origins(
        Some("https://ok.example.com/, http://localhost:3000//"),
        true,
    );
    assert_eq!(origins.len(), 2);
    assert_eq!(origins[0], "https://ok.example.com");
    assert_eq!(origins[1], "http://localhost:3000");
}

/// SEC-05: HS256 は32バイト未満の JWT 秘密鍵を拒否する（RFC 7518 §3.2）
#[test]
fn test_jwt_secret_minimum_length() {
    assert!(validate_jwt_secret(&"a".repeat(32)).is_ok());
    assert!(validate_jwt_secret("short_secret").is_err());
}
