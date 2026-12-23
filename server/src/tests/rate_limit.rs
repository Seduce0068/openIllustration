use super::*;

/// R4-02: レート制限設定の境界値。
#[test]
fn test_rate_limit_configuration() {
    assert_eq!(crate::rate_limit_per_min(None), 60);
    assert_eq!(crate::rate_limit_per_min(Some("2")), 2);
    assert_eq!(crate::rate_limit_per_min(Some("0")), 60);
    assert_eq!(crate::rate_limit_per_min(Some("601")), 60);
    assert_eq!(crate::rate_limit_per_min(Some("bad")), 60);
    assert_eq!(crate::max_concurrent_requests(None), 16);
    assert_eq!(crate::max_concurrent_requests(Some("1")), 1);
    assert_eq!(crate::max_concurrent_requests(Some("0")), 16);
    assert_eq!(crate::max_concurrent_requests(Some("257")), 16);
    assert_eq!(crate::max_concurrent_requests(Some("bad")), 16);

    // R2-ENV: read_env 分類を数値パーサ入力と固定警告へ変換する（生バイト非保持）。
    let utf8 = common::env::EnvValue::Utf8("42".to_string());
    let (input, warning) = crate::numeric_env_value("RATE_LIMIT_PER_MIN", &utf8);
    assert_eq!(input, Some("42"));
    assert_eq!(warning, None);
    assert_eq!(crate::rate_limit_per_min(input), 42);

    let missing = common::env::EnvValue::Missing;
    let (input, warning) = crate::numeric_env_value("RATE_LIMIT_PER_MIN", &missing);
    assert_eq!(input, None);
    assert_eq!(warning, None);
    assert_eq!(crate::rate_limit_per_min(input), 60);

    let non_utf8 = common::env::EnvValue::NonUtf8;
    let (input, warning) = crate::numeric_env_value("RATE_LIMIT_PER_MIN", &non_utf8);
    assert_eq!(input, None);
    assert_eq!(crate::rate_limit_per_min(input), 60);
    // 固定文言はキー名のみで値・生バイトを含まない。
    assert_eq!(
        warning.as_deref(),
        Some("RATE_LIMIT_PER_MIN is not valid UTF-8; using default")
    );

    // P1-ENV: 範囲付き分類は「正規化後の値が入力と一致しない」場合に固定文言警告を出す。
    // 未設定・範囲内・下限・上限は警告なし、範囲外・タイポ・非 UTF-8 は警告あり。
    fn classify(env: &common::env::EnvValue) -> (Option<&str>, Option<String>) {
        crate::numeric_env_value_in_range("RATE_LIMIT_PER_MIN", env, 1u32, 600)
    }
    assert_eq!(classify(&common::env::EnvValue::Missing), (None, None));
    for valid in ["1", "60", "600"] {
        let env = common::env::EnvValue::Utf8(valid.to_string());
        let (input, warning) = classify(&env);
        assert_eq!(input, Some(valid));
        assert_eq!(warning, None, "value={valid}");
    }
    for invalid in ["0", "601", "abc", "01", " 60 "] {
        let env = common::env::EnvValue::Utf8(invalid.to_string());
        let (input, warning) = classify(&env);
        assert_eq!(input, Some(invalid));
        assert_eq!(
            warning.as_deref(),
            Some("RATE_LIMIT_PER_MIN is invalid or outside 1..=600; using default"),
            "value={invalid:?}"
        );
    }
    let non_utf8 = common::env::EnvValue::NonUtf8;
    let (input, warning) = classify(&non_utf8);
    assert_eq!(input, None);
    assert_eq!(
        warning.as_deref(),
        Some("RATE_LIMIT_PER_MIN is not valid UTF-8; using default")
    );
}

/// P1-BIND: BIND_ADDR / PORT の起動時解決。既定・有効値・不正値・特権ポートを検証する。
#[test]
fn test_bind_addr_port_resolution_boundaries() {
    use common::env::EnvValue;

    // 未設定は現行の `[::]:3000`。
    assert_eq!(
        crate::resolve_bind_addr(EnvValue::Missing, EnvValue::Missing).unwrap(),
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 0], 3000))
    );
    // IPv4 / IPv6 の受理値と下限ポート 1024。
    assert_eq!(
        crate::resolve_bind_addr(
            EnvValue::Utf8("127.0.0.1".to_string()),
            EnvValue::Utf8("8080".to_string())
        )
        .unwrap(),
        SocketAddr::from(([127, 0, 0, 1], 8080))
    );
    assert_eq!(
        crate::resolve_bind_addr(
            EnvValue::Utf8("::1".to_string()),
            EnvValue::Utf8("1024".to_string())
        )
        .unwrap(),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 1024)
    );

    // 不正 IP・非 UTF-8 は固定文言で拒否（値はエコーしない）。
    for bad in [
        EnvValue::Utf8("not-an-ip".to_string()),
        EnvValue::Utf8("127.0.0.1:3000".to_string()),
        EnvValue::NonUtf8,
    ] {
        assert_eq!(
            crate::resolve_bind_addr(bad, EnvValue::Missing),
            Err(crate::BIND_ADDR_INVALID)
        );
    }
    // 不正・特権（<1024）・範囲外・非 UTF-8 ポートも固定文言で拒否。
    for bad in [
        EnvValue::Utf8("abc".to_string()),
        EnvValue::Utf8("0".to_string()),
        EnvValue::Utf8("80".to_string()),
        EnvValue::Utf8("65536".to_string()),
        EnvValue::NonUtf8,
    ] {
        assert_eq!(
            crate::resolve_bind_addr(EnvValue::Missing, bad),
            Err(crate::PORT_INVALID)
        );
    }
    assert!(!crate::BIND_ADDR_INVALID.contains("not-an-ip"));
    assert!(!crate::PORT_INVALID.contains("65536"));
}

/// P1-ENV: RUST_LOG と数値 env の起動時警告境界（既定・範囲内・範囲外・非 UTF-8）。
#[test]
fn test_startup_env_warning_boundaries() {
    use common::env::EnvValue;

    // RUST_LOG: 未設定 / 有効フィルタは警告なし、非 UTF-8・空・不正フィルタは固定文言。
    assert_eq!(crate::rust_log_filter(&EnvValue::Missing).1, None);
    assert_eq!(
        crate::rust_log_filter(&EnvValue::Utf8("info".to_string())).1,
        None
    );
    for bad in [
        EnvValue::NonUtf8,
        EnvValue::Utf8(String::new()),
        EnvValue::Utf8("server=not-a-level".to_string()),
    ] {
        assert_eq!(
            crate::rust_log_filter(&bad).1,
            Some(crate::RUST_LOG_INVALID_WARNING)
        );
    }
    assert_eq!(
        crate::RUST_LOG_INVALID_WARNING,
        "RUST_LOG is not a valid filter directive; using the default filter (info; value redacted)"
    );

    // 7 つの数値 env の範囲外がすべて固定文言警告になる（値・生バイトは非エコー）。
    macro_rules! out_of_range {
        ($name:expr, $value:expr, $min:expr, $max:expr) => {{
            let env = $value;
            let (input, warning) = crate::numeric_env_value_in_range($name, &env, $min, $max);
            assert!(input.is_some(), "{}", $name);
            let expected = format!(
                "{} is invalid or outside {}..={}; using default",
                $name, $min, $max
            );
            assert_eq!(warning.as_deref(), Some(expected.as_str()), "{}", $name);
            assert!(
                !warning.unwrap().contains("999999999"),
                "{} must not echo the value",
                $name
            );
        }};
    }
    out_of_range!(
        "RATE_LIMIT_PER_MIN",
        EnvValue::Utf8("999999999".to_string()),
        1u32,
        600u32
    );
    out_of_range!(
        "MAX_CONCURRENT_REQUESTS",
        EnvValue::Utf8("999999999".to_string()),
        1usize,
        256usize
    );
    out_of_range!(
        "IPFS_TIMEOUT_SECS",
        EnvValue::Utf8("999999999".to_string()),
        1u64,
        300u64
    );
    out_of_range!(
        "IPFS_MAX_ATTEMPTS",
        EnvValue::Utf8("999999999".to_string()),
        1usize,
        5usize
    );
    out_of_range!(
        "OIDC_HTTP_TIMEOUT_SECS",
        EnvValue::Utf8("999999999".to_string()),
        1u64,
        60u64
    );
    out_of_range!(
        "MODERATION_FINALIZE_INTERVAL_SECS",
        EnvValue::Utf8("999999999".to_string()),
        30u64,
        3600u64
    );
    out_of_range!(
        "GRACEFUL_DRAIN_TIMEOUT_SECS",
        EnvValue::Utf8("999999999".to_string()),
        1u64,
        300u64
    );

    // 未設定・境界値・範囲内は警告なし（既定値フォールバックの判定と一致）。
    assert_eq!(
        crate::numeric_env_value_in_range(
            "GRACEFUL_DRAIN_TIMEOUT_SECS",
            &EnvValue::Missing,
            1u64,
            300u64
        ),
        (None, None)
    );
    for valid in ["1", "30", "300"] {
        let value = EnvValue::Utf8(valid.to_string());
        let (input, warning) =
            crate::numeric_env_value_in_range("GRACEFUL_DRAIN_TIMEOUT_SECS", &value, 1u64, 300u64);
        assert_eq!(input, Some(valid));
        assert_eq!(warning, None, "value={valid}");
    }
}

/// R4-02: `MAX_CONCURRENT_REQUESTS` の境界値。
/// 実装は `.filter(|n| (1..=256).contains(n)).unwrap_or(DEFAULT)` なので、
/// 範囲外の値は上限 256 へクランプせず既定値 16 に倒れる（安全側の既定）。
#[test]
fn test_max_concurrent_requests_defaults_and_bounds() {
    // 未設定と有効範囲内の値。
    assert_eq!(
        crate::max_concurrent_requests(None),
        16,
        "未設定は既定値 16"
    );
    assert_eq!(
        crate::max_concurrent_requests(Some("1")),
        1,
        "下限 1 は有効"
    );
    assert_eq!(
        crate::max_concurrent_requests(Some("16")),
        16,
        "既定値そのもの"
    );
    assert_eq!(
        crate::max_concurrent_requests(Some("256")),
        256,
        "上限 256 は有効"
    );

    // 不正値・範囲外はすべて既定値 16 にフォールバックする。
    assert_eq!(crate::max_concurrent_requests(Some("0")), 16, "0 は範囲外");
    assert_eq!(
        crate::max_concurrent_requests(Some("-1")),
        16,
        "負数はパース失敗"
    );
    assert_eq!(
        crate::max_concurrent_requests(Some("bad")),
        16,
        "非数値はパース失敗"
    );
    assert_eq!(
        crate::max_concurrent_requests(Some("")),
        16,
        "空文字はパース失敗"
    );
    assert_eq!(
        crate::max_concurrent_requests(Some("257")),
        16,
        "上限超過はクランプではなく既定値に倒れる"
    );
    assert_eq!(
        crate::max_concurrent_requests(Some("999999999999999999999999")),
        16,
        "極端な過大値（usize オーバーフロー）も既定値に倒れる"
    );
}

/// CORS プリフライト（OPTIONS）はレート制限のクォータを消費しない。
#[tokio::test]
async fn test_rate_limit_ignores_preflight() {
    use std::num::NonZeroU32;
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    let state = Arc::new(AppState {
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        db,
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
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: Some(Arc::new(crate::RateLimitState::new(
            governor::RateLimiter::keyed(governor::Quota::per_minute(NonZeroU32::new(1).unwrap())),
            16,
            16,
        ))),
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let app = build_router(state);
    let peer = test_ipv6_peer();

    // 3 回の OPTIONS はクォータを消費せず、その後の GET が通る。
    for _ in 0..3 {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::options("/metrics/client-events")
                    .body(Body::empty())
                    .unwrap(),
                peer,
            ))
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    let response = app
        .oneshot(with_peer(
            Request::get("/no-such-path").body(Body::empty()).unwrap(),
            peer,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// R4-02: IP 単位のレート制限が 429 で拒否すること。
#[tokio::test]
async fn test_rate_limit_rejects_excess_requests() {
    use std::num::NonZeroU32;
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    let state = Arc::new(AppState {
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        db,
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
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: Some(Arc::new(crate::RateLimitState::new(
            governor::RateLimiter::keyed(governor::Quota::per_minute(NonZeroU32::new(2).unwrap())),
            16,
            16,
        ))),
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let app = build_router(state);

    // 2 回は成功（404 でもレート制限は通過）、3 回目で 429。
    let peer = test_ipv6_peer();
    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::get("/no-such-path").body(Body::empty()).unwrap(),
                peer,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/no-such-path").body(Body::empty()).unwrap(),
            peer,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);

    // 監視用エンドポイントは制限対象外。
    let health = app
        .oneshot(with_peer(
            Request::get("/health").body(Body::empty()).unwrap(),
            peer,
        ))
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
}

const RATE_LIMIT_CLIENT_A: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0xa));

// B は A と異なる /64 に置く（同一 /64 では /64 マスクにより同一バケットになる）。
const RATE_LIMIT_CLIENT_B: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0, 0, 0, 0xb));

async fn rate_limit_request(app: Router, peer: IpAddr, forwarded: Option<IpAddr>) -> StatusCode {
    let mut req = Request::get("/no-such-path").body(Body::empty()).unwrap();
    if let Some(client) = forwarded {
        req.headers_mut().insert(
            "x-forwarded-for",
            client.to_string().parse::<HeaderValue>().unwrap(),
        );
    }
    app.oneshot(with_peer(req, peer)).await.unwrap().status()
}

/// レート制限キーは extensions の解決済み IP を優先し、無ければピアを使う。
#[test]
fn test_rate_limit_key_prefers_resolved_client_ip() {
    // peer と解決済み IP は異なる /64 に置き、マスク後も区別できるようにする。
    let peer: IpAddr = "2001:db8:1::9".parse().unwrap();
    let resolved: IpAddr = "2001:db8:2::a".parse().unwrap();
    let mut req = Request::get("/no-such-path").body(Body::empty()).unwrap();
    assert_eq!(crate::rate_limit_key(peer, &req), "2001:db8:1::");
    req.extensions_mut().insert(resolved);
    assert_eq!(crate::rate_limit_key(peer, &req), "2001:db8:2::");
}

/// IPv6 レート制限キーは /64 へマスクされ、同一 /64 内の末尾回転では
/// 新しいバケットを得られない（SEC-01 / レート制限バイパス防止）。
/// IPv4 は /32 のまま、mapped 形式は IPv4 として扱う。
#[test]
fn test_rate_limit_key_masks_ipv6_to_slash64() {
    let a: IpAddr = "2001:db8:abcd:1234::1".parse().unwrap();
    let b: IpAddr = "2001:db8:abcd:1234:ffff::dead".parse().unwrap();
    let other_subnet: IpAddr = "2001:db8:abcd:1235::1".parse().unwrap();
    assert_eq!(crate::rate_limit_key_for_ip(a), "2001:db8:abcd:1234::");
    assert_eq!(
        crate::rate_limit_key_for_ip(a),
        crate::rate_limit_key_for_ip(b),
        "same /64 must share one bucket regardless of interface identifier rotation"
    );
    assert_ne!(
        crate::rate_limit_key_for_ip(a),
        crate::rate_limit_key_for_ip(other_subnet),
        "different /64 must not share a bucket"
    );
    assert_eq!(
        crate::rate_limit_key_for_ip("203.0.113.9".parse().unwrap()),
        "203.0.113.9"
    );
    assert_eq!(
        crate::rate_limit_key_for_ip("::ffff:203.0.113.9".parse().unwrap()),
        "203.0.113.9",
        "IPv4-mapped IPv6 must canonicalize to the IPv4 key, not collapse into ::/64"
    );
}

/// キー数が上限に達したら古いキーを掃除しても下回らなければ拒否する。
#[test]
fn test_rate_limit_key_cap_rejects_when_full() {
    use std::num::NonZeroU32;
    let mut limit = crate::RateLimitState::new(
        governor::RateLimiter::keyed(governor::Quota::per_minute(NonZeroU32::new(60).unwrap())),
        16,
        16,
    );
    limit.max_keys = 2;
    let metrics = crate::Metrics::default();
    assert!(!crate::rate_limit_key_cap_exceeded(&limit, &metrics));
    // 2 キー分を投入して上限へ達させる（check_key はキーを新規作成する）。
    let _ = limit.limiter.check_key(&"2001:db8::".to_string());
    let _ = limit.limiter.check_key(&"2001:db8:1::".to_string());
    assert!(
        crate::rate_limit_key_cap_exceeded(&limit, &metrics),
        "at-cap limiter with only recent keys must report exceeded (fail-closed)"
    );
    assert_eq!(metrics.rate_limiter_sweeps.load(Ordering::Relaxed), 1);
}

/// 独立 sweeper が finalize 周期に依存せず回収回数を進めること。
#[tokio::test]
async fn test_rate_limit_sweeper_runs_independently_of_finalizer() {
    use std::num::NonZeroU32;
    let metrics = Arc::new(crate::Metrics::default());
    let rate_limit = Arc::new(crate::RateLimitState::new(
        governor::RateLimiter::keyed(governor::Quota::per_minute(NonZeroU32::new(60).unwrap())),
        16,
        16,
    ));
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    let sweeper = tokio::spawn(crate::run_rate_limit_sweeper(
        Some(rate_limit),
        Arc::clone(&metrics),
        shutdown_rx,
        Duration::from_millis(20),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while metrics.rate_limiter_sweeps.load(Ordering::Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("independent sweeper must tick without any finalizer");
    shutdown_tx.send(()).expect("shutdown signal");
    sweeper.await.expect("sweeper must stop cleanly");
    assert_eq!(crate::RATE_LIMIT_SWEEP_INTERVAL, Duration::from_secs(60));
}

/// 信頼プロキシ配下では XFF 解決済みクライアント IP ごとに独立バケットを持つ。
/// クライアント A の 2 回目までは成功し 3 回目が 429 でも、
/// 別バケットのクライアント B は 404 のままである。
#[tokio::test]
async fn test_rate_limit_uses_resolved_client_ip_under_trusted_proxy() {
    let state = rate_limit_test_state(2).await;
    let app = Router::new()
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            state,
            crate::rate_limit_middleware,
        ))
        .layer(axum::middleware::from_fn(trusted_network_middleware));

    // A: 2 回通過、3 回目で 429。
    assert_eq!(
        rate_limit_request(app.clone(), RATE_LIMIT_PROXY, Some(RATE_LIMIT_CLIENT_A)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        rate_limit_request(app.clone(), RATE_LIMIT_PROXY, Some(RATE_LIMIT_CLIENT_A)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        rate_limit_request(app.clone(), RATE_LIMIT_PROXY, Some(RATE_LIMIT_CLIENT_A)).await,
        StatusCode::TOO_MANY_REQUESTS
    );

    // B は独立バケットなので A の 429 の影響を受けない。
    assert_eq!(
        rate_limit_request(app, RATE_LIMIT_PROXY, Some(RATE_LIMIT_CLIENT_B)).await,
        StatusCode::NOT_FOUND
    );
}

/// SEC-01 / レート制限バイパス: 同一 /64 内で末尾を回転させても
/// バケットは共有され、先頭へ偽 IPv6 を差し込んでも実バケットから
/// 逃げられない（追記型 XFF の先頭偽装は採用されない）。
#[tokio::test]
async fn test_rate_limit_same_slash64_and_spoofed_prefix_share_bucket() {
    let state = rate_limit_test_state(2).await;
    let app = Router::new()
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            state,
            crate::rate_limit_middleware,
        ))
        .layer(axum::middleware::from_fn(trusted_network_middleware));

    // 実クライアント A（2001:db8::a）のバケットを 2 回で使い切る。
    assert_eq!(
        rate_limit_request(app.clone(), RATE_LIMIT_PROXY, Some(RATE_LIMIT_CLIENT_A)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        rate_limit_request(app.clone(), RATE_LIMIT_PROXY, Some(RATE_LIMIT_CLIENT_A)).await,
        StatusCode::NOT_FOUND
    );
    // 同一 /64 の別末尾アドレス B'（2001:db8::b = CLIENT_B とは別 /64 の旧値）は
    // 同じ /64 マスクキーのため 429 になる（末尾回転で逃げられない）。
    let rotated: IpAddr = "2001:db8::b".parse().unwrap();
    assert_eq!(
        rate_limit_request(app.clone(), RATE_LIMIT_PROXY, Some(rotated)).await,
        StatusCode::TOO_MANY_REQUESTS,
        "rotating the interface identifier within one /64 must not bypass the limit"
    );

    // 追記型 XFF の先頭へ偽 IPv6（2001:db8::dead）を差し込んでも、
    // 解決されるのは最右端の非信頼 IP（実クライアント A）のため 429 のまま。
    let mut req = Request::get("/no-such-path").body(Body::empty()).unwrap();
    req.headers_mut().insert(
        "x-forwarded-for",
        format!("2001:db8::dead, {RATE_LIMIT_CLIENT_A}, {RATE_LIMIT_PROXY}")
            .parse::<HeaderValue>()
            .unwrap(),
    );
    let status = app
        .oneshot(with_peer(req, RATE_LIMIT_PROXY))
        .await
        .unwrap()
        .status();
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "spoofed leftmost IPv6 must not move the request into a fresh bucket"
    );
}

/// 回帰: XFF 未設定／信頼プロキシ外ではピア IP がキーになる。
#[tokio::test]
async fn test_rate_limit_key_falls_back_to_peer_without_trusted_proxy() {
    let build_app = |state: Arc<AppState>| {
        Router::new()
            .fallback(|| async { StatusCode::NOT_FOUND })
            .layer(axum::middleware::from_fn_with_state(
                state,
                crate::rate_limit_middleware,
            ))
            .layer(axum::middleware::from_fn(untrusted_network_middleware))
    };

    // 信頼プロキシ外からの XFF は無視され、ピア IP バケットで制限される。
    let app = build_app(rate_limit_test_state(2).await);
    for _ in 0..2 {
        assert_eq!(
            rate_limit_request(
                app.clone(),
                RATE_LIMIT_UNTRUSTED_PEER,
                Some(RATE_LIMIT_CLIENT_B)
            )
            .await,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        rate_limit_request(app, RATE_LIMIT_UNTRUSTED_PEER, Some(RATE_LIMIT_CLIENT_B)).await,
        StatusCode::TOO_MANY_REQUESTS
    );

    // XFF 未設定でも同じくピア IP がキーになる（独立した limiter で確認）。
    let app = build_app(rate_limit_test_state(2).await);
    for _ in 0..2 {
        assert_eq!(
            rate_limit_request(app.clone(), RATE_LIMIT_UNTRUSTED_PEER, None).await,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        rate_limit_request(app, RATE_LIMIT_UNTRUSTED_PEER, None).await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// R4-02: 同時実行上限 1 の動作を実リクエストで検証する。
///
/// 1 個目を遅延ハンドラで保持している間は 2 個目が 429 になり、
/// 1 個目を解放して permit が返却されると再リクエストが通る。
/// レート制限（IP 単位クォータ）は十分大きくして同時実行上限だけを切り分ける。
#[tokio::test]
async fn test_concurrent_request_limit_rejects_second_and_releases_permit() {
    // ハンドラの開始通知と、1 個目を保持するための通知。
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_entered = Arc::clone(&entered);
    let handler_release = Arc::clone(&release);

    let state = rate_limit_test_state_with_concurrency(100, 1).await;
    // permit の取得／返却を直接観測するためのハンドル（layer に渡す前に複製）。
    let concurrency = Arc::clone(&state.rate_limit.as_ref().unwrap().api_concurrency);
    let app = Router::new()
        .route(
            "/hold",
            axum::routing::get(move || {
                let entered = Arc::clone(&handler_entered);
                let release = Arc::clone(&handler_release);
                async move {
                    entered.notify_one();
                    release.notified().await;
                    StatusCode::OK
                }
            }),
        )
        .route("/fast", axum::routing::get(|| async { StatusCode::OK }))
        .layer(axum::middleware::from_fn_with_state(
            state,
            crate::rate_limit_middleware,
        ));

    let peer = test_ipv6_peer();
    let hold_request = || Request::get("/hold").body(Body::empty()).unwrap();
    let fast_request = || Request::get("/fast").body(Body::empty()).unwrap();

    // 1 個目を別タスクで開始し、ハンドラ到達（permit 取得済み）まで待つ。
    let first = tokio::spawn({
        let app = app.clone();
        async move {
            app.oneshot(with_peer(hold_request(), peer))
                .await
                .unwrap()
                .status()
        }
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("1 個目のリクエストがハンドラに到達しなかった");
    assert_eq!(
        concurrency.available_permits(),
        0,
        "1 個目が唯一の permit を保持していること"
    );

    // 2 個目は /fast（即座に応答する）へ送る。permit が無いため 429 になる。
    // /fast を使うことで、失敗分岐が外れた mutation ではハングせず 200 となり即検知できる。
    let second = app
        .clone()
        .oneshot(with_peer(fast_request(), peer))
        .await
        .unwrap()
        .status();
    assert_eq!(
        second,
        StatusCode::TOO_MANY_REQUESTS,
        "同時実行上限を超えた 2 個目は 429 で拒否されること"
    );

    // 1 個目を解放して完了を待つ。
    release.notify_one();
    assert_eq!(first.await.unwrap(), StatusCode::OK);
    assert_eq!(
        concurrency.available_permits(),
        1,
        "1 個目の完了で permit が返却されること"
    );

    // permit が返却されているので、次のリクエストは通る。
    let third = app
        .oneshot(with_peer(fast_request(), peer))
        .await
        .unwrap()
        .status();
    assert_eq!(
        third,
        StatusCode::OK,
        "permit 解放後は再リクエストが通ること"
    );
}

/// 外部取得系と一般 API の分類: IPFS 取得とピン留めだけが外部プールへ行く。
#[test]
fn test_external_fetch_request_classification() {
    use axum::http::Method;
    let cid = "bafkreitestcid";
    assert!(crate::is_external_fetch_request(
        &Method::GET,
        &format!("/content/{cid}")
    ));
    assert!(crate::is_external_fetch_request(
        &Method::HEAD,
        &format!("/content/{cid}")
    ));
    assert!(crate::is_external_fetch_request(
        &Method::POST,
        "/content/upload"
    ));
    // 一般 API 系は外部プールへ行かない。
    assert!(!crate::is_external_fetch_request(&Method::GET, "/content"));
    assert!(!crate::is_external_fetch_request(
        &Method::GET,
        &format!("/content/{cid}/audit")
    ));
    assert!(!crate::is_external_fetch_request(
        &Method::POST,
        &format!("/content/{cid}/favorite")
    ));
    assert!(!crate::is_external_fetch_request(
        &Method::POST,
        &format!("/content/{cid}/support")
    ));
    assert!(!crate::is_external_fetch_request(
        &Method::GET,
        "/content/upload"
    ));
    assert!(!crate::is_external_fetch_request(
        &Method::GET,
        "/auth/login"
    ));
}

/// セマフォ分離: 外部取得リクエストが permit を保持していても
/// 一般 API は 429 にならず、外部取得の 2 個目だけが 429 になる。
#[tokio::test]
async fn test_external_fetch_permit_does_not_block_api_requests() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_entered = Arc::clone(&entered);
    let handler_release = Arc::clone(&release);

    // API / 外部とも上限 1。レート制限クォータは十分大きく隔離する。
    let state = rate_limit_test_state_with_pools(100, 1, 1).await;
    let app = Router::new()
        .route(
            "/content/heldcid",
            axum::routing::get(move || {
                let entered = Arc::clone(&handler_entered);
                let release = Arc::clone(&handler_release);
                async move {
                    entered.notify_one();
                    release.notified().await;
                    StatusCode::OK
                }
            }),
        )
        .route("/fast", axum::routing::get(|| async { StatusCode::OK }))
        .layer(axum::middleware::from_fn_with_state(
            state,
            crate::rate_limit_middleware,
        ));

    let peer = test_ipv6_peer();
    let first = tokio::spawn({
        let app = app.clone();
        async move {
            app.oneshot(with_peer(
                Request::get("/content/heldcid")
                    .body(Body::empty())
                    .unwrap(),
                peer,
            ))
            .await
            .unwrap()
            .status()
        }
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("外部取得リクエストがハンドラに到達しなかった");

    // 外部プールを占有中でも一般 API は通る（分離の核心）。
    let api_status = app
        .clone()
        .oneshot(with_peer(
            Request::get("/fast").body(Body::empty()).unwrap(),
            peer,
        ))
        .await
        .unwrap()
        .status();
    assert_eq!(
        api_status,
        StatusCode::OK,
        "held external fetch must not starve the API semaphore pool"
    );

    // 外部取得の 2 個目は外部プール上限で 429。
    let second_external = app
        .clone()
        .oneshot(with_peer(
            Request::get("/content/heldcid")
                .body(Body::empty())
                .unwrap(),
            peer,
        ))
        .await
        .unwrap()
        .status();
    assert_eq!(second_external, StatusCode::TOO_MANY_REQUESTS);

    release.notify_one();
    assert_eq!(first.await.unwrap(), StatusCode::OK);
}

/// R1-17: 信頼属性必須モードでは OIDC callback / refresh を年齢ゲートで拒否する。
#[tokio::test]
async fn test_trusted_age_mode_blocks_oidc_callback_and_refresh() {
    let policy = common::age::AgePolicy {
        enforcement_mode: common::age::AgeEnforcementMode::TrustedAttributeRequired,
        ..common::age::AgePolicy::default()
    };
    let (app, oidc, mock, _db) = setup_app_with_oidc_and_age_policy(policy).await;

    // callback は state を消費する前に拒否される。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/auth/oidc/callback?code=test-code&state=any-state")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // refresh もクッキーより先に拒否される。
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/refresh")
                .header(header::COOKIE, "refresh_token=anything")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // 参照を残さないためのダミー利用（ mock / oidc は拒否経路では未使用）。
    let _ = (oidc, mock);
}

/// 敵対的レビュー: 明示設定必須なのに未設定の場合、callback / refresh も 403 にする。
/// 信頼属性必須モードだけで設定チェックしていた抜け穴の回帰テスト。
#[tokio::test]
async fn test_require_explicit_configuration_blocks_oidc_callback_and_refresh() {
    let policy = common::age::AgePolicy {
        require_explicit_configuration: true,
        ..common::age::AgePolicy::default()
    };
    let (app, oidc, mock, _db) = setup_app_with_oidc_and_age_policy(policy).await;

    // callback は state を消費する前に共通ゲートで拒否される。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/auth/oidc/callback?code=test-code&state=any-state")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // refresh もクッキーより先に同じ共通ゲートで拒否される。
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/refresh")
                .header(header::COOKIE, "refresh_token=anything")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // auth_verify も同じ共通ゲートに載る。require=1 未充足 + trusted_mode +
    // 有効な verified_claims でも、クレーム検証 / nonce 消費より前に 403 になる。
    let gated_policy = common::age::AgePolicy {
        require_explicit_configuration: true,
        ..trusted_age_policy()
    };
    let (gated_app, _gated_db) = setup_verified_age_app(gated_policy).await;
    let nonce = crate::issue_mock_nonce_for_test();
    let (status, _) = post_verify(&gated_app, verified_verify_body(&nonce, "jpki-test", "")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let _ = (oidc, mock);
}
