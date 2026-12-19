use super::*;

/// INT-01 / CONTENT-03: IPFS から取得したデータの SHA-256 が
/// DB の checksum と一致しない場合、コンテンツを返さず 502 で拒否する。
/// 認証切れの 401 と区別し、本文には固定文言のみを返す。
#[tokio::test]
async fn test_content_checksum_verification_fails_on_tamper() {
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: b"tampered content".to_vec(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111f".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) =
        setup_app_with_options(vec![gateway.template.clone()], Duration::from_secs(1), true).await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111f', 'Novel', 'test_user', 'correct_hash_123', 'Approved');",
        (),
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111f")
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

    assert_eq!(
        response.status(),
        StatusCode::BAD_GATEWAY,
        "checksum mismatch must be reported as an upstream failure, not an auth error"
    );
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(
        body.contains("Upstream content failed integrity verification"),
        "rejection must come from integrity verification: {body}"
    );
    assert!(
        !body.contains("Integrity check failed"),
        "the old 401 auth error message must not be reused: {body}"
    );
    assert!(
        !body.contains("tampered content"),
        "gateway body must not be returned: {body}"
    );
    assert!(
        !body.contains("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111f"),
        "raw CID must not leak into the error body: {body}"
    );
    assert!(
        !body.contains("correct_hash_123"),
        "raw checksum must not leak into the error body: {body}"
    );
}

/// CONTENT-02: ストリーム途中で切断された応答は不完全なデータとして返さない。
#[tokio::test]
async fn test_get_content_rejects_truncated_stream() {
    let body = b"partial content".to_vec();
    let checksum = sha256_hex(&body);
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111j".to_string()),
        inflated_content_length: Some(body.len() as u64 + 100),
    })
    .await;
    let (app, db) =
        setup_app_with_options(vec![gateway.template.clone()], Duration::from_secs(1), true).await;
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111j', 'Novel', 'test_user', ?, 'Approved');",
        [checksum.clone()],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111j")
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
    assert!(
        response.status().is_server_error() || response.status().is_client_error(),
        "a truncated stream must not be returned as valid content: {}",
        response.status()
    );
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        !text.contains("partial content"),
        "partial body must not leak: {text}"
    );
}

/// CONTENT-03: checksum が一致する場合だけ、完全なデータを返す。
#[tokio::test]
async fn test_get_content_returns_verified_bytes() {
    let body = b"valid jxl codestream".to_vec();
    let checksum = sha256_hex(&body);
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111n".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) =
        setup_app_with_options(vec![gateway.template.clone()], Duration::from_secs(1), true).await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111n', 'Illustration', 'test_user', ?, 'Approved');",
        [checksum.clone()],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111n")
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

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/jxl");
    assert_eq!(response.headers()["X-Content-Type-Options"], "nosniff");
    assert_eq!(response.headers()["X-Frame-Options"], "DENY");
    assert_eq!(response.headers()["x-forensic-checksum"], checksum.as_str());
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bytes[..], &body[..]);
}

/// CONTENT-02: 10 MiB を超える応答は 400 で拒否する。
#[tokio::test]
async fn test_get_content_rejects_oversize_body() {
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: vec![0u8; 10 * 1024 * 1024 + 1],
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Y".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) =
        setup_app_with_options(vec![gateway.template.clone()], Duration::from_secs(1), true).await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Y', 'Illustration', 'test_user', 'unused', 'Approved');",
        (),
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Y")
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

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(
        body.contains("IPFS content exceeds size limit"),
        "rejection must come from the size limit: {body}"
    );
}

/// CONTENT-02: ゲートウェイが応答しない場合は 500 を返し、
/// 部分データを完全なコンテンツとして返さない。
#[tokio::test]
async fn test_get_content_times_out_gateway() {
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: b"late".to_vec(),
        delay: Duration::from_secs(5),
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111i".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) = setup_app_with_options(
        vec![gateway.template.clone()],
        Duration::from_millis(100),
        true,
    )
    .await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111i', 'Illustration', 'test_user', 'unused', 'Approved');",
        (),
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111i")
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
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(
        body.contains("Internal server error"),
        "internal details must stay hidden: {body}"
    );
    assert!(
        !body.contains("late"),
        "gateway body must not be returned: {body}"
    );
}

/// CONTENT-02: 先頭のゲートウェイが失敗しても、次のゲートウェイで成功すれば返す。
#[tokio::test]
async fn test_get_content_falls_back_to_next_gateway() {
    let failing = MockGateway::start(MockResponse {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        body: Vec::new(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111K".to_string()),
        inflated_content_length: None,
    })
    .await;
    let body = b"fallback content".to_vec();
    let checksum = sha256_hex(&body);
    let healthy = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111K".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) = setup_app_with_options(
        vec![failing.template.clone(), healthy.template.clone()],
        Duration::from_secs(1),
        true,
    )
    .await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111K', 'Illustration', 'test_user', ?, 'Approved');",
        [checksum],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111K")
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

    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bytes[..], &body[..]);
}

/// CONTENT-02: 先頭ゲートウェイがストリーム途中で切断（chunk() エラー）しても、
/// 次のゲートウェイへフェイルオーバーして完全な本文を返す。
#[tokio::test]
async fn test_get_content_chunk_error_falls_back_to_next_gateway() {
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111K";
    let truncated = b"partial content from broken gateway".to_vec();
    let failing = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: truncated.clone(),
        delay: Duration::ZERO,
        expected_cid: Some(cid.to_string()),
        // 実際より長い Content-Length を宣言して chunk() をエラーにする。
        inflated_content_length: Some(truncated.len() as u64 + 100),
    })
    .await;
    let body = b"content from healthy gateway".to_vec();
    let checksum = sha256_hex(&body);
    let healthy = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some(cid.to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) = setup_app_with_options(
        vec![failing.template.clone(), healthy.template.clone()],
        Duration::from_secs(1),
        true,
    )
    .await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES (?, 'Illustration', 'test_user', ?, 'Approved');",
        [cid, checksum.as_str()],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get(format!("/content/{cid}"))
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

    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bytes[..], &body[..]);
    assert!(
        !bytes
            .windows(truncated.len())
            .any(|window| window == truncated.as_slice()),
        "truncated gateway body must not leak: {}",
        String::from_utf8_lossy(&bytes)
    );
}

/// CONTENT-02: 全ゲートウェイがストリーム途中で切断した場合は 500 を返し、
/// 部分データを完全なコンテンツとして返さない（fail-closed）。
#[tokio::test]
async fn test_get_content_all_gateways_chunk_error_returns_error() {
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1115";
    let secret = b"secret partial body";
    let first = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: secret.to_vec(),
        delay: Duration::ZERO,
        expected_cid: Some(cid.to_string()),
        inflated_content_length: Some(secret.len() as u64 + 100),
    })
    .await;
    let second = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: secret.to_vec(),
        delay: Duration::ZERO,
        expected_cid: Some(cid.to_string()),
        inflated_content_length: Some(secret.len() as u64 + 100),
    })
    .await;
    let (app, db) = setup_app_with_options(
        vec![first.template.clone(), second.template.clone()],
        Duration::from_secs(1),
        true,
    )
    .await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES (?, 'Illustration', 'test_user', 'unused', 'Approved');",
        [cid],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get(format!("/content/{cid}"))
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
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains("Internal server error"), "{body}");
    assert!(
        !body.contains("secret partial body"),
        "gateway body leaked: {body}"
    );
}

/// SSRF-REDIRECT: ゲートウェイが 302 で内部サービスへリダイレクトしても
/// 追従せず、リダイレクト先へ到達しないことを検証する。
/// リダイレクトを追従すれば checksum が一致して 200 になるよう仕掛ける。
#[tokio::test]
async fn test_get_content_does_not_follow_gateway_redirect() {
    let target_body = b"metadata from internal service".to_vec();
    let scenario = RedirectScenario::start(target_body.clone()).await;
    let checksum = sha256_hex(&target_body);
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111K";
    let (app, db) = setup_app_with_options(
        vec![scenario.gateway_template.clone()],
        Duration::from_secs(1),
        true,
    )
    .await;
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES (?, 'Illustration', 'test_user', ?, 'Approved');",
        [cid, checksum.as_str()],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get(format!("/content/{cid}"))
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

    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "3xx must be rejected instead of being followed"
    );
    assert_eq!(
        scenario.target_hits.load(Ordering::SeqCst),
        0,
        "the redirect target must never be reached"
    );
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        !text.contains("metadata from internal service"),
        "redirect target body must not leak: {text}"
    );
}

/// SSRF-REDIRECT: 302 を返すゲートウェイは無視し、次のゲートウェイへ
/// フェイルオーバーする（3xx の Location 先へは接続しない）。
#[tokio::test]
async fn test_get_content_redirect_falls_back_to_next_gateway() {
    let scenario = RedirectScenario::start(b"internal metadata".to_vec()).await;
    let body = b"content from healthy gateway".to_vec();
    let checksum = sha256_hex(&body);
    let healthy = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111f".to_string()),
        inflated_content_length: None,
    })
    .await;
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111f";
    let (app, db) = setup_app_with_options(
        vec![scenario.gateway_template.clone(), healthy.template.clone()],
        Duration::from_secs(1),
        true,
    )
    .await;
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES (?, 'Illustration', 'test_user', ?, 'Approved');",
        [cid, checksum.as_str()],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get(format!("/content/{cid}"))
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

    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bytes[..], &body[..]);
    assert_eq!(
        scenario.target_hits.load(Ordering::SeqCst),
        0,
        "failover must not contact the redirect target"
    );
}

/// CONTENT-02: 10 MiB ちょうどの応答は受理する（境界の off-by-one 検出）。
#[tokio::test]
async fn test_get_content_accepts_exact_size_limit() {
    let body = vec![0u8; 10 * 1024 * 1024];
    let checksum = sha256_hex(&body);
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111A".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) =
        setup_app_with_options(vec![gateway.template.clone()], Duration::from_secs(5), true).await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111A', 'Illustration', 'test_user', ?, 'Approved');",
        [checksum],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111A")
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

    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(bytes.len(), body.len());
}

/// CONTENT-02: ゲートウェイが未設定の場合は 500 を返す。
#[tokio::test]
async fn test_get_content_without_gateways_returns_500() {
    let (app, db) = setup_app_with_options(Vec::new(), Duration::from_secs(1), true).await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111U', 'Illustration', 'test_user', 'unused', 'Approved');",
        (),
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111U")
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
}

/// CONTENT-02: 全ゲートウェイが失敗した場合は 500 を返し、
/// ゲートウェイの応答本文を漏らさない。
#[tokio::test]
async fn test_get_content_all_gateways_fail() {
    let first = MockGateway::start(MockResponse {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        body: b"secret gateway body".to_vec(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1115".to_string()),
        inflated_content_length: None,
    })
    .await;
    let second = MockGateway::start(MockResponse {
        status: StatusCode::BAD_GATEWAY,
        body: b"another secret".to_vec(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1115".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) = setup_app_with_options(
        vec![first.template.clone(), second.template.clone()],
        Duration::from_secs(1),
        true,
    )
    .await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1115', 'Illustration', 'test_user', 'unused', 'Approved');",
        (),
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1115")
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
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains("Internal server error"), "{body}");
    assert!(
        !body.contains("secret gateway body"),
        "gateway body leaked: {body}"
    );
    assert!(
        !body.contains("another secret"),
        "gateway body leaked: {body}"
    );
}

/// CONTENT-03: Novel は Markdown の Content-Type を返す。
#[tokio::test]
async fn test_get_content_novel_returns_markdown_mime() {
    let body = b"novel markdown".to_vec();
    let checksum = sha256_hex(&body);
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body: body.clone(),
        delay: Duration::ZERO,
        expected_cid: Some("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111W".to_string()),
        inflated_content_length: None,
    })
    .await;
    let (app, db) =
        setup_app_with_options(vec![gateway.template.clone()], Duration::from_secs(1), true).await;

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111W', 'Novel', 'test_user', ?, 'Approved');",
        [checksum],
    )
    .await
    .unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111W")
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

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/markdown; charset=utf-8"
    );
}

/// AUTH-01: ALLOW_MOCK_AUTH が無効な場合、mock_token を受理しない。
#[tokio::test]
async fn test_mock_token_rejected_when_mock_auth_disabled() {
    let (app, _db) = setup_app_with_options(Vec::new(), Duration::from_secs(1), false).await;

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(verify_body("1990-01-01", "JP")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// AUTH-01: ALLOW_MOCK_AUTH が無効な場合、ゼロ署名の投稿を拒否する。
/// トークン主体と owner_hash を一致させ、署名検証まで到達させる。
#[tokio::test]
async fn test_zero_signature_rejected_when_mock_auth_disabled() {
    let (app, db) = setup_app_with_options(Vec::new(), Duration::from_secs(1), false).await;
    let (owner_hash, _private_key) = insert_juror(&db).await;
    let token = generate_token(TEST_JWT_SECRET, &owner_hash).await;
    let boundary = "auth01-zero-signature";
    let body = multipart_upload_body_full(
        boundary,
        "upload.jxl",
        "image/jxl",
        &[0xFF, 0x0A, 0x01, 0x00],
        None,
        &owner_hash,
        &[0u8; 256],
    );

    let (status, response_body) = send_upload(&app, &token, boundary, body).await;

    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "zero signature must be rejected: {response_body}"
    );
    assert!(
        response_body.contains("Invalid digital signature"),
        "rejection must come from signature verification: {response_body}"
    );

    // public_key_der が NULL のモック作成ユーザーが実署名を提示しても
    // NULL デコードで 500 にならず、既存の 401 経路へ載る。
    let null_key_user = "null_key_user";
    db.execute(
        "INSERT INTO users (user_hash, public_key_der) VALUES (?, NULL)",
        [null_key_user],
    )
    .await
    .unwrap();
    let null_key_token = generate_token(TEST_JWT_SECRET, null_key_user).await;
    let boundary = "auth01-null-public-key";
    let body = multipart_upload_body_full(
        boundary,
        "upload.jxl",
        "image/jxl",
        &[0xFF, 0x0A, 0x01, 0x00],
        None,
        null_key_user,
        &[0x11u8; 256],
    );
    let (status, response_body) = send_upload(&app, &null_key_token, boundary, body).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "NULL public_key_der must yield 401, not 500: {response_body}"
    );
    assert!(
        response_body.contains("Invalid digital signature"),
        "NULL public_key_der must ride the existing 401 path: {response_body}"
    );
}

/// ALLOW_MOCK_AUTH=1 でも空署名・不正長の全ゼロ署名はアップロードで受理しない。
#[tokio::test]
async fn test_upload_rejects_empty_and_wrong_length_zero_signatures() {
    let (app, db) = setup_app_with_db().await;
    // 不正長署名はモックを通らず RSA 検証へ進むため、公開鍵を登録しておく。
    use rsa::pkcs8::DecodePrivateKey;
    let private_key = PrivateKey::from_pkcs8_pem(&test_rsa_private_pem()).unwrap();
    let public_der = private_key
        .to_public_key()
        .to_public_key_der()
        .unwrap()
        .to_vec();
    db.execute(
        "UPDATE users SET public_key_der = ? WHERE user_hash = 'test_user'",
        [public_der],
    )
    .await
    .unwrap();
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    for (len, expected) in [
        (0usize, StatusCode::BAD_REQUEST),
        (64, StatusCode::UNAUTHORIZED),
        (66, StatusCode::UNAUTHORIZED),
    ] {
        let boundary = format!("signature-length-{len}");
        let body = multipart_upload_body_full(
            &boundary,
            "upload.jxl",
            "image/jxl",
            &[0xFF, 0x0A, 0x01, 0x00],
            None,
            "test_user",
            &vec![0u8; len],
        );
        let (status, response_body) = send_upload(&app, &token, &boundary, body).await;
        assert_eq!(status, expected, "signature length {len}: {response_body}");
    }
}

/// Audit log chain integrity test
#[tokio::test]
async fn test_audit_log_chain_integrity() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db).await;

    // Insert required users first
    db.execute("INSERT INTO users (user_hash) VALUES ('user1')", ())
        .await
        .unwrap();
    db.execute("INSERT INTO users (user_hash) VALUES ('user2')", ())
        .await
        .unwrap();

    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1116', 'Illustration', 'user1', 'hash1', 'Approved')",
        (),
    )
    .await
    .unwrap();

    let tx = db.transaction().await.unwrap();

    update_content_status(
        &tx,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1116",
        "Reported",
        "user2",
        "First report",
    )
    .await
    .unwrap();
    update_content_status(
        &tx,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A1116",
        "Rejected",
        "SYSTEM",
        "Consensus reached",
    )
    .await
    .unwrap();

    tx.commit().await.unwrap();

    let mut rows = db
        .query(
            "SELECT entry_hash, previous_log_hash FROM content_audit_log ORDER BY log_id",
            (),
        )
        .await
        .unwrap();

    let mut prev_hash = "GENESIS_HASH".to_string();
    while let Some(row) = rows.next().await.unwrap() {
        let stored_prev: String = row.get(1).unwrap();
        assert_eq!(stored_prev, prev_hash, "Audit chain broken");
        prev_hash = row.get(0).unwrap();
    }
}
