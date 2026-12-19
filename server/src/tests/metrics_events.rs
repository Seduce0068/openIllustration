use super::*;

// ---- メトリクス ----

fn read_metric(body: &str, name: &str) -> u64 {
    body.lines()
        .find_map(|line| line.strip_prefix(name).map(str::trim))
        .unwrap_or_else(|| panic!("metric {name} not found"))
        .parse()
        .unwrap()
}

/// `/metrics` から HTTP カウンタ（requests, errors）を一組で読み取る。
/// `/metrics` 自体は observe_metrics の除外対象なので、この読み取りはカウンタを増やさない。
async fn read_http_metrics(app: &Router) -> (u64, u64) {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/metrics").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body =
        String::from_utf8(to_bytes(response.into_body(), 4096).await.unwrap().to_vec()).unwrap();
    (
        read_metric(&body, "openillustration_http_requests_total"),
        read_metric(&body, "openillustration_http_errors_total"),
    )
}

/// 現在の中立化 URL カウンタ値を `/metrics` から読み取る。
async fn read_neutralized_metric(app: &Router) -> u64 {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/metrics").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body =
        String::from_utf8(to_bytes(response.into_body(), 4096).await.unwrap().to_vec()).unwrap();
    read_metric(&body, "openillustration_neutralized_urls_total")
}

async fn read_ui_error_metric(app: &Router) -> u64 {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/metrics").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body =
        String::from_utf8(to_bytes(response.into_body(), 8192).await.unwrap().to_vec()).unwrap();
    read_metric(&body, "openillustration_client_ui_errors_total")
}

#[tokio::test]
async fn test_metrics_expose_prometheus_counters() {
    let app = setup_app().await;

    let before = app
        .clone()
        .oneshot(with_peer(
            Request::get("/metrics").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(before.status(), StatusCode::OK);
    let content_type = before.headers()[header::CONTENT_TYPE].to_str().unwrap();
    assert!(content_type.starts_with("text/plain"));
    let before_body =
        String::from_utf8(to_bytes(before.into_body(), 4096).await.unwrap().to_vec()).unwrap();
    let requests_before = read_metric(&before_body, "openillustration_http_requests_total");
    let errors_before = read_metric(&before_body, "openillustration_http_errors_total");
    let neutralized_before = read_metric(&before_body, "openillustration_neutralized_urls_total");

    // 404 を発生させ、エラーカウンタが進むことを確認する。
    let missing = app
        .clone()
        .oneshot(with_peer(
            Request::get("/no-such-path").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // クライアントイベントを送り、専用カウンタが1リクエストにつき1だけ進むことを確認する。
    let event = app
        .clone()
        .oneshot(client_event_request(Body::from(
            r#"{"event":"neutralized_url","count":3}"#,
        )))
        .await
        .unwrap();
    assert_eq!(event.status(), StatusCode::NO_CONTENT);

    let after = app
        .oneshot(with_peer(
            Request::get("/metrics").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let after_body =
        String::from_utf8(to_bytes(after.into_body(), 4096).await.unwrap().to_vec()).unwrap();
    let requests_after = read_metric(&after_body, "openillustration_http_requests_total");
    let errors_after = read_metric(&after_body, "openillustration_http_errors_total");
    let neutralized_after = read_metric(&after_body, "openillustration_neutralized_urls_total");
    // 注入されたカウンタは他テストと共有されないため、正確な差分を検証できる。
    // 増えるのは /no-such-path と /metrics/client-events の 2 件だけ
    // （前後の /metrics スクレイプは除外される）。
    assert_eq!(
        requests_after,
        requests_before + 2,
        "requests must be counted exactly"
    );
    assert_eq!(
        errors_after,
        errors_before + 1,
        "each 4xx response must increment the error counter exactly once"
    );
    assert_eq!(
        neutralized_after,
        neutralized_before + 1,
        "neutralized URL counter must advance by one per accepted event"
    );
}

/// 監視用の 3 パスは observe_metrics から除外され、requests/errors が増えない。
#[tokio::test]
async fn test_metrics_exclude_health_ready_and_metrics_paths() {
    let app = setup_app().await;
    let (requests_before, errors_before) = read_http_metrics(&app).await;

    for path in ["/health", "/ready", "/metrics"] {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::get(path).body(Body::empty()).unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path} must be healthy");
        let _ = to_bytes(response.into_body(), 8192).await.unwrap();
    }

    let (requests_after, errors_after) = read_http_metrics(&app).await;
    assert_eq!(
        requests_after, requests_before,
        "monitoring paths must not increment requests"
    );
    assert_eq!(
        errors_after, errors_before,
        "monitoring paths must not increment errors"
    );
}

/// 監視パスでも GET 以外（例: POST /metrics）はカウンタへ計上される。
/// 除外は GET スクレイプだけを対象にし、非 GET のエラーを取りこぼさないための回帰テスト。
#[tokio::test]
async fn test_metrics_count_non_get_requests_to_monitoring_paths() {
    let app = setup_app().await;
    let (requests_before, errors_before) = read_http_metrics(&app).await;

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/metrics").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    // /metrics は get(metrics) のみ。POST は 405 となり errors にも計上される。
    assert_eq!(
        response.status(),
        StatusCode::METHOD_NOT_ALLOWED,
        "POST /metrics must not be treated as a monitoring scrape"
    );
    let _ = to_bytes(response.into_body(), 8192).await.unwrap();

    let (requests_after, errors_after) = read_http_metrics(&app).await;
    assert_eq!(
        requests_after,
        requests_before + 1,
        "non-GET requests to monitoring paths must increment requests"
    );
    assert_eq!(
        errors_after,
        errors_before + 1,
        "non-GET error responses on monitoring paths must increment errors"
    );
}

/// finalizer/purge カウンタが HELP/TYPE 付きで /metrics に公開される。
#[tokio::test]
async fn test_metrics_expose_finalizer_counters() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::get("/metrics").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // ADR-0013 P4: /metrics にも nosniff / X-Frame-Options / CSP を付与する。
    // no-store は監視パス対象外のため、ここでは3ヘッダのみを個別検証する。
    assert_eq!(response.headers()["X-Content-Type-Options"], "nosniff");
    assert_eq!(response.headers()["X-Frame-Options"], "DENY");
    assert_eq!(
        response.headers()["Content-Security-Policy"],
        "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    // R2-SERVER: 監視用パスは no-store の付与対象外（スクレイプを阻害しない）。
    assert!(
        !response.headers().contains_key(header::CACHE_CONTROL),
        "monitoring endpoint must not be forced to no-store"
    );
    let body =
        String::from_utf8(to_bytes(response.into_body(), 8192).await.unwrap().to_vec()).unwrap();

    for (name, metric_type) in [
        ("openillustration_finalizer_ticks_total", "counter"),
        ("openillustration_finalizer_processed_total", "counter"),
        ("openillustration_finalizer_lock_busy_total", "counter"),
        ("openillustration_finalizer_failures_total", "counter"),
        (
            "openillustration_finalizer_last_success_timestamp_seconds",
            "gauge",
        ),
    ] {
        assert!(
            body.contains(&format!("# HELP {name} ")),
            "missing HELP line for {name}"
        );
        assert!(
            body.contains(&format!("# TYPE {name} {metric_type}")),
            "missing TYPE line for {name}"
        );
        let _ = read_metric(&body, name);
    }
}

// ---- observe_metrics は最外側で全レスポンスを捕捉する ----

/// レート制限の 429 は内側で短絡するが、最外側の observe_metrics に計上される。
#[tokio::test]
async fn test_metrics_count_rate_limited_response() {
    let app = build_router(rate_limit_test_state(1).await);
    let peer = test_ipv6_peer();

    // 先にクォータを使い切り、計測開始直後から 429 が返る状態にする。
    let first = app
        .clone()
        .oneshot(with_peer(
            Request::get("/no-such-path").body(Body::empty()).unwrap(),
            peer,
        ))
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::NOT_FOUND);

    let (requests_before, errors_before) = read_http_metrics(&app).await;

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/no-such-path").body(Body::empty()).unwrap(),
            peer,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);

    let (requests_after, errors_after) = read_http_metrics(&app).await;
    // 429 の 1 件だけが増える（前後の GET /metrics は除外される）。
    assert_eq!(requests_after, requests_before + 1);
    assert_eq!(errors_after, errors_before + 1);
}

/// IP ゲートの 403 は内側で短絡するが、最外側の observe_metrics に計上される。
/// 監視パスは除外されるため、トリガーには通常のパスを使う。
#[tokio::test]
async fn test_metrics_count_ipv4_forbidden_response() {
    let _env_guard = ENV_LOCK.lock().await;
    test_remove_env("ALLOW_IPV4_LOCALHOST");
    let app = setup_app().await;
    let (requests_before, errors_before) = read_http_metrics(&app).await;

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/no-such-path").body(Body::empty()).unwrap(),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let (requests_after, errors_after) = read_http_metrics(&app).await;
    assert_eq!(requests_after, requests_before + 1);
    assert_eq!(errors_after, errors_before + 1);
}

/// サイズ拒否の 413 は内側で短絡するが、最外側の observe_metrics に計上される。
#[tokio::test]
async fn test_metrics_count_oversized_body_rejection() {
    let app = setup_app().await;
    let (requests_before, errors_before) = read_http_metrics(&app).await;

    // Content-Length だけを 10 MiB 超に宣言すれば reject_oversized_body が 413 を返す。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/content/upload")
                .header(header::CONTENT_LENGTH, (10 * 1024 * 1024 + 1).to_string())
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let (requests_after, errors_after) = read_http_metrics(&app).await;
    // 413 の 1 件だけが増える（前後の GET /metrics は除外される）。
    assert_eq!(requests_after, requests_before + 1);
    assert_eq!(errors_after, errors_before + 1);
}

/// CORS プリフライトの短絡レスポンスも最外側の observe_metrics に計上される。
#[tokio::test]
async fn test_metrics_count_cors_preflight() {
    let app = setup_app().await;
    let (requests_before, errors_before) = read_http_metrics(&app).await;

    let response = app
        .clone()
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

    let (requests_after, errors_after) = read_http_metrics(&app).await;
    // プリフライトの 1 件だけが増える（前後の GET /metrics は除外される）。
    assert_eq!(requests_after, requests_before + 1);
    assert_eq!(errors_after, errors_before);
}

// ---- クライアントイベント集計（URL 本文を送らず件数だけを集計する） ----

/// 正常系: count 指定 / 省略 / 上限値がそれぞれ正確に加算される。
#[tokio::test]
async fn test_client_events_neutralized_url_increments_counter() {
    let app = setup_app().await;
    let before = read_neutralized_metric(&app).await;

    let response = app
        .clone()
        .oneshot(client_event_request(Body::from(
            r#"{"event":"neutralized_url","count":7}"#,
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(
        to_bytes(response.into_body(), 16).await.unwrap().is_empty(),
        "204 response must have no body"
    );
    // count の値にかかわらず、1 リクエストにつきカウンタは 1 だけ進む。
    assert_eq!(read_neutralized_metric(&app).await, before + 1);

    // ADR-0013 P4: ui_error も受け付け、専用カウンタのみが進む（機微情報は送らない）。
    let ui_before = read_ui_error_metric(&app).await;
    let response = app
        .clone()
        .oneshot(client_event_request(Body::from(
            r#"{"event":"ui_error","count":3}"#,
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(read_ui_error_metric(&app).await, ui_before + 1);
    assert_eq!(read_neutralized_metric(&app).await, before + 1);

    // count 省略時は 1。
    let response = app
        .clone()
        .oneshot(client_event_request(Body::from(
            r#"{"event":"neutralized_url"}"#,
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(read_neutralized_metric(&app).await, before + 2);

    // 上限 1000 も受け付ける。
    let response = app
        .clone()
        .oneshot(client_event_request(Body::from(
            r#"{"event":"neutralized_url","count":1000}"#,
        )))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(read_neutralized_metric(&app).await, before + 3);

    // 加算は 1 固定: 同じリクエストを N 回送れば before + 3 + N になる。
    for n in 1..=3u64 {
        let response = app
            .clone()
            .oneshot(client_event_request(Body::from(
                r#"{"event":"neutralized_url","count":1000}"#,
            )))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(read_neutralized_metric(&app).await, before + 3 + n);
    }
}

/// 異常系: 不正な event / count / JSON は 400 で、カウンタを一切動かさない。
#[tokio::test]
async fn test_client_events_rejects_invalid_payloads() {
    let app = setup_app().await;
    let before = read_neutralized_metric(&app).await;

    let invalid_bodies = [
        r#"{"event":"other_event","count":1}"#,
        r#"{"event":"neutralized_url ","count":1}"#,
        r#"{"event":"neutralized_url","count":0}"#,
        r#"{"event":"neutralized_url","count":1001}"#,
        r#"{"event":"neutralized_url","count":-1}"#,
        r#"{"event":"neutralized_url","count":1.5}"#,
        r#"{"event":"neutralized_url","count":"1"}"#,
        r#"{"event":"neutralized_url","count":null}"#,
        r#"{"event":123,"count":1}"#,
        r#"{"event":"neutralized_url","count":1,"url":"https://example.com/secret"}"#,
        r#"{"event":"neutralized_url","count":1,"ip":"203.0.113.1"}"#,
        r#"{"event":"neutralized_url","count":1,"user_agent":"ua"}"#,
        r#"{"event":"ui_error","count":1,"url":"https://example.com/secret"}"#,
        r#"{"event":"ui_error","count":1,"ip":"203.0.113.1"}"#,
        r#"{}"#,
        r#"[]"#,
        r#"not json"#,
    ];
    for body in invalid_bodies {
        let response = app
            .clone()
            .oneshot(client_event_request(Body::from(body)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "body: {body}");
        assert!(
            to_bytes(response.into_body(), 1024)
                .await
                .unwrap()
                .is_empty(),
            "error response must have no body: {body}"
        );
    }
    // どの不正入力も加算してはならない（絶対値ではなく差分で検証）。
    assert_eq!(read_neutralized_metric(&app).await, before);
}

/// 1 KiB を超えるボディは 400 で、境界値の 1024 バイトは受け付ける。
#[tokio::test]
async fn test_client_events_rejects_oversized_body() {
    let app = setup_app().await;
    let before = read_neutralized_metric(&app).await;

    // JSON の末尾空白でパディングする（未知キーは deny_unknown_fields で拒否される）。
    let base = br#"{"event":"neutralized_url","count":1}"#;
    let padding = 1024 - base.len();

    let mut exact_body = base.to_vec();
    exact_body.extend(vec![b' '; padding]);
    assert_eq!(exact_body.len(), 1024);
    let response = app
        .clone()
        .oneshot(client_event_request(Body::from(exact_body)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(read_neutralized_metric(&app).await, before + 1);

    // Content-Length なしの 1025 バイト（to_bytes 側の上限で拒否される経路）。
    let mut too_large = base.to_vec();
    too_large.extend(vec![b' '; padding + 1]);
    assert_eq!(too_large.len(), 1025);
    let response = app
        .clone()
        .oneshot(client_event_request(Body::from(too_large)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // ID-06: 1 KiB 超過の短絡 400 もセキュリティヘッダ/相関IDを維持する。
    assert_security_headers(&response);
    assert!(!response.headers()["x-request-id"].is_empty());
    assert!(
        to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(read_neutralized_metric(&app).await, before + 1);

    // Content-Length が 10 MiB 超の宣言でも 413 ではなく 400（本文なし）。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/metrics/client-events")
                .header(header::CONTENT_LENGTH, "10485761")
                .body(Body::from(r#"{"event":"neutralized_url"}"#))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(read_neutralized_metric(&app).await, before + 1);
}

/// このエンドポイントも既存の IP 単位レート制限の対象（除外されていない）。
#[tokio::test]
async fn test_client_events_is_rate_limited() {
    let app = build_router(rate_limit_test_state(2).await);
    let peer = test_ipv6_peer();

    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/metrics/client-events")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"event":"neutralized_url"}"#))
                    .unwrap(),
                peer,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    let response = app
        .oneshot(with_peer(
            Request::post("/metrics/client-events")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"event":"neutralized_url"}"#))
                .unwrap(),
            peer,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
}
