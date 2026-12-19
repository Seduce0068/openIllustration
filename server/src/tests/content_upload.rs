use super::*;

/// GOV-01: 報告後に Reported へ遷移
#[tokio::test]
async fn test_mod_report_sets_reported_status() {
    let (app, db) = setup_app_with_db().await;
    let report_body = json!({
        "report_id": 0,
        "target_cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        "reason": "Illegal content",
        "status": "Pending"
    });

    let response = app
        .oneshot(with_peer(
            Request::post("/mod/report")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "reporter").await
                    ),
                )
                .body(Body::from(report_body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let mut rows = db
        .query("SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g'", ())
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(status, "Reported");
}

/// レビュー中の重複通報は拒否し、通報行を増やさない
#[tokio::test]
async fn test_duplicate_report_rejected() {
    let (app, db) = setup_app_with_db().await;
    let report_body = json!({
        "report_id": 0,
        "target_cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        "reason": "First report",
        "status": "Pending"
    });

    let first = app
        .clone()
        .oneshot(with_peer(
            Request::post("/mod/report")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "reporter").await
                    ),
                )
                .body(Body::from(report_body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);

    let second = app
        .oneshot(with_peer(
            Request::post("/mod/report")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "reporter2").await
                    ),
                )
                .body(Body::from(report_body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(
        second.status(),
        StatusCode::BAD_REQUEST,
        "duplicate report while under review must be rejected"
    );

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM reports WHERE target_cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g'",
            (),
        )
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1, "only the first report must be recorded");
}

/// 存在しないコンテンツへの通報は 404
#[tokio::test]
async fn test_report_missing_content_returns_404() {
    let (app, _db) = setup_app_with_db().await;
    let report_body = json!({
        "report_id": 0,
        "target_cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111S",
        "reason": "No such content",
        "status": "Pending"
    });

    let response = app
        .oneshot(with_peer(
            Request::post("/mod/report")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "reporter").await
                    ),
                )
                .body(Body::from(report_body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// 不正なCIDの通報は 400
#[tokio::test]
async fn test_report_rejects_invalid_cid() {
    let (app, _db) = setup_app_with_db().await;
    let report_body = json!({
        "report_id": 0,
        "target_cid": "bad-cid",
        "reason": "Invalid CID",
        "status": "Pending"
    });

    let response = app
        .oneshot(with_peer(
            Request::post("/mod/report")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "reporter").await
                    ),
                )
                .body(Body::from(report_body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// 通報リクエストを送信し、レスポンスを返す
async fn post_report(app: &Router, cid: &str, reason: &str) -> Response {
    let body = json!({
        "report_id": 0,
        "target_cid": cid,
        "reason": reason,
        "status": "Pending"
    });
    app.clone()
        .oneshot(with_peer(
            Request::post("/mod/report")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "reporter").await
                    ),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap()
}

/// 審査中コンテンツへの二重通報は 400 で拒否され、reports は 1 件のまま
#[tokio::test]
async fn test_report_duplicate_rejected() {
    let (app, db) = setup_app_with_db().await;

    let first = post_report(
        &app,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        "first report",
    )
    .await;
    assert_eq!(
        first.status(),
        StatusCode::OK,
        "first report must be accepted"
    );

    let second = post_report(
        &app,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        "second report",
    )
    .await;
    assert_eq!(second.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(second.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("already under review"),
        "client must receive the duplicate-report rejection: {text}"
    );

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM reports WHERE target_cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g'",
            (),
        )
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1, "duplicate report must not create a second row");
}

/// 空または過大な reason の通報は 400 で拒否され、有効な reason は前後空白を除去して保存する
#[tokio::test]
async fn test_report_reason_validated() {
    let (app, db) = setup_app_with_db().await;

    for reason in ["", "   ", &"x".repeat(2001)] {
        let response = post_report(
            &app,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
            reason,
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "reason {reason:?} must be rejected"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(
            text.contains("Invalid report reason"),
            "client must receive the reason rejection: {text}"
        );
    }

    let accepted = post_report(
        &app,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        "  legit concern  ",
    )
    .await;
    assert_eq!(
        accepted.status(),
        StatusCode::OK,
        "valid reason must be accepted"
    );

    let mut rows = db
        .query(
            "SELECT reason FROM reports WHERE target_cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g'",
            (),
        )
        .await
        .unwrap();
    let stored: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(stored, "legit concern", "stored reason must be trimmed");
}

/// INT-02: zip は拒否
#[test]
fn test_reject_zip_content_type() {
    assert!(validate_upload_content_type(Some("application/zip")).is_err());
    assert!(validate_upload_content_type(Some("image/jxl")).is_ok());
    assert!(validate_upload_content_type(Some("text/markdown")).is_ok());
    assert!(validate_upload_content_type(Some("image/png")).is_err());
    assert!(validate_upload_content_type(Some("text/html")).is_err());
    assert!(validate_upload_content_type(Some("application/x-image/jxl")).is_err());
    assert!(validate_upload_content_type(Some("text/markdown; charset=utf-8")).is_ok());
}

#[test]
fn test_upload_bytes_match_declared_content_kind() {
    assert!(validate_upload_content("Illustration", &[0xff, 0x0a, 0x01]).is_ok());
    assert!(validate_upload_content("Illustration", b"not an image").is_err());
    assert!(validate_upload_content("Novel", b"# title\n").is_ok());
    assert!(validate_upload_content("Novel", &[0xff, 0xfe]).is_err());
}

#[tokio::test]
async fn test_upload_rejects_unknown_multipart_fields() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let boundary = "test-boundary";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"unexpected\"\r\n\r\nvalue\r\n--{boundary}--\r\n"
    );
    let response = app
        .oneshot(with_peer(
            Request::post("/content/upload")
                .header("authorization", format!("Bearer {token}"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body.into_bytes()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// CONTENT-01: 実 RSA 鍵で署名したアップロードが受理され、改ざんが拒否される。
#[tokio::test]
async fn test_upload_accepts_real_rsa_signature() {
    use rsa::pkcs1v15::SigningKey;
    use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey};
    use rsa::signature::{SignatureEncoding, Signer};

    let private_pem = test_rsa_private_pem();
    let private_key = PrivateKey::from_pkcs8_pem(&private_pem).unwrap();
    let public_der = private_key
        .to_public_key()
        .to_public_key_der()
        .unwrap()
        .to_vec();

    let (app, db) = setup_app_with_db().await;
    db.execute(
        "UPDATE users SET public_key_der = ? WHERE user_hash = 'test_user'",
        [public_der],
    )
    .await
    .unwrap();

    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let file_bytes = vec![0xFF, 0x0A, 0x01, 0x42];
    let signing_key = SigningKey::<Sha256>::new(private_key);
    let signature = signing_key.sign(&file_bytes).to_bytes().to_vec();

    let boundary = "real-rsa-signature";
    let body = multipart_upload_body_full(
        boundary,
        "upload.jxl",
        "image/jxl",
        &file_bytes,
        Some("0"),
        "test_user",
        &signature,
    );
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/content/upload")
                .header("authorization", format!("Bearer {token}"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a valid real signature must pass"
    );

    // 同じ署名を別バイト列で使い回すと拒否される。
    let tampered_bytes = vec![0xFF, 0x0A, 0x01, 0x43];
    let boundary = "reused-signature";
    let body = multipart_upload_body_full(
        boundary,
        "upload.jxl",
        "image/jxl",
        &tampered_bytes,
        Some("0"),
        "test_user",
        &signature,
    );
    let response = app
        .oneshot(with_peer(
            Request::post("/content/upload")
                .header("authorization", format!("Bearer {token}"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// CONTENT-01: 同一フィールドの重複は ambiguous な解釈を避けるため 400 で拒否する。
#[tokio::test]
async fn test_upload_rejects_duplicate_fields() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    // price を2回送る（片方だけなら正常な本文）。
    let duplicate_price = |boundary: &str| -> Vec<u8> {
        let mut body = Vec::new();
        for price in ["0", "100"] {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"price\"\r\n\r\n{price}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"upload.jxl\"\r\nContent-Type: image/jxl\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&[0xFF, 0x0A, 0x00, 0x01]);
        body.extend_from_slice(
            format!(
                "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"owner_hash\"\r\n\r\ntest_user\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"signature\"\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&[0u8; 256]);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        body
    };

    let boundary = "duplicate-price";
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/content/upload")
                .header("authorization", format!("Bearer {token}"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(duplicate_price(boundary)))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert!(
        String::from_utf8_lossy(&body).contains("Duplicate price field"),
        "rejection must name the duplicated field: {}",
        String::from_utf8_lossy(&body)
    );
}

/// CONTENT-01: file / owner_hash / signature の重複も 400 で拒否する。
#[tokio::test]
async fn test_upload_rejects_duplicate_other_fields() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    // 重複させたいフィールド名と、拒否メッセージに含まれる語。
    let cases = [
        ("file", "Duplicate file field"),
        ("owner_hash", "Duplicate owner_hash field"),
        ("signature", "Duplicate signature field"),
    ];

    for (duplicate, expected) in cases {
        let boundary = "dup-other";
        let mut body = Vec::new();
        let part = |name: &str, value: &str| {
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
        };
        // 対象フィールドを2回、それ以外を1回ずつ送る。
        for _ in 0..2 {
            if duplicate == "file" {
                body.extend_from_slice(
                    format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"upload.jxl\"\r\nContent-Type: image/jxl\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(&[0xFF, 0x0A, 0x00, 0x01]);
                body.extend_from_slice(b"\r\n");
            } else {
                body.extend_from_slice(part(duplicate, "x").as_bytes());
            }
        }
        if duplicate != "file" {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"upload.jxl\"\r\nContent-Type: image/jxl\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(&[0xFF, 0x0A, 0x00, 0x01]);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(part("owner_hash", "test_user").as_bytes());
        body.extend_from_slice(part("signature", "sig").as_bytes());
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/content/upload")
                    .header("authorization", format!("Bearer {token}"))
                    .header(
                        "content-type",
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "field={duplicate}"
        );
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains(expected), "field={duplicate}: {text}");
    }
}

/// CONTENT-01: 負価格・非整数・64bit範囲外の価格は保存前に400で拒否する。
/// 価格以外は正常な multipart 本文で送信し、400 が価格検証そのものに
/// 由来することを保証する（価格検証を外すと200で保存される）。
#[tokio::test]
async fn test_upload_rejects_invalid_price() {
    let (app, db) = setup_app_with_db().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let invalid_prices = [
        ("-1", "price must not be negative"),
        ("1.5", "price must be an integer"),
        ("not-an-integer", "price must be an integer"),
        // 64bit整数の範囲外は切り捨てずに拒否する。
        ("9223372036854775808", "price must be an integer"),
        ("-9223372036854775809", "price must be an integer"),
        ("-9223372036854775808", "price must not be negative"),
        // 注文上限超过は注文不可能な価格として拒否する。
        ("1000001", "price must not exceed 1000000"),
        ("9223372036854775807", "price must not exceed 1000000"),
    ];
    for (index, (price, expected_error)) in invalid_prices.into_iter().enumerate() {
        let boundary = format!("invalid-price-{index}");
        let body = multipart_upload_body(&boundary, &[0xFF, 0x0A, 0x00, index as u8], Some(price));
        let (status, response_body) = send_upload(&app, &token, &boundary, body).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "price {price:?} must be rejected"
        );
        assert!(
            response_body.contains(expected_error),
            "price {price:?} must fail on price validation, got {response_body}"
        );
    }

    // 拒否は外部保存より前に起きる（fixture の1件のみが残る）。
    let mut rows = db.query("SELECT COUNT(*) FROM contents", ()).await.unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1, "rejected uploads must not be persisted");
}

/// CONTENT-01: 許可外 MIME は400で拒否する。本文は有効な JPEG XL シグネチャにし、
/// 400 が Content-Type 検査に由来することを保証する（検査を外すと200で保存される）。
#[tokio::test]
async fn test_upload_rejects_unsupported_media_type() {
    let (app, db) = setup_app_with_db().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let boundary = "unsupported-media-type";
    let body = multipart_upload_body_as(
        boundary,
        "payload.zip",
        "application/zip",
        &[0xFF, 0x0A, 0x01, 0x02, 0x03],
        None,
    );

    let (status, response_body) = send_upload(&app, &token, boundary, body).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "application/zip must be rejected, got {response_body}"
    );
    assert!(
        response_body.contains("Unsupported content type"),
        "application/zip must fail on content type validation, got {response_body}"
    );

    let mut rows = db.query("SELECT COUNT(*) FROM contents", ()).await.unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1, "rejected uploads must not be persisted");
}

/// CONTENT-01: アップロード本文が 10 MiB を超える場合は 413 で拒否される。
#[tokio::test]
async fn test_upload_rejects_body_over_10mib() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let boundary = "oversize-body";
    let mut file_bytes = vec![0xFF, 0x0A];
    file_bytes.resize(10 * 1024 * 1024 + 1, 0x00);
    let body = multipart_upload_body(boundary, &file_bytes, Some("0"));

    let response = app
        .oneshot(with_peer(
            Request::post("/content/upload")
                .header("authorization", format!("Bearer {token}"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header("content-length", body.len().to_string())
                .body(Body::from(body))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let status = response.status();
    // ID-06: 短絡 413 も外側ミドルウェアのセキュリティヘッダ/相関IDを維持する。
    assert_security_headers(&response);
    assert!(!response.headers()["x-request-id"].is_empty());
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    // Content-Length 検査ミドルウェアが Multipart extractor より先に 413 を返す。
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "bodies over 10 MiB must be rejected: {}",
        String::from_utf8_lossy(&body)
    );
}

/// CONTENT-01: 正常な価格境界（未指定=既定値、明示的な下限0、注文上限）は
/// 受理され、指定した値がそのまま保存される。
#[tokio::test]
async fn test_upload_accepts_valid_price_boundaries() {
    let cases: [(Option<&str>, i64); 3] = [
        (None, 0),
        (Some("0"), 0),
        (Some("1000000"), MAX_ORDER_JPY as i64),
    ];

    for (index, (price, expected)) in cases.into_iter().enumerate() {
        let (app, db) = setup_app_with_db().await;
        let token = generate_token(TEST_JWT_SECRET, "test_user").await;
        let boundary = format!("valid-price-{index}");
        let body = multipart_upload_body(&boundary, &[0xFF, 0x0A, 0x01, index as u8], price);
        let (status, response_body) = send_upload(&app, &token, &boundary, body).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "price {price:?} must be accepted, got {response_body}"
        );

        let cid: String = serde_json::from_str(&response_body).unwrap();
        let mut rows = db
            .query("SELECT price FROM contents WHERE cid = ?", [cid])
            .await
            .unwrap();
        let stored: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            stored, expected,
            "price {price:?} must be stored unmodified"
        );
    }
}

/// 同一コンテンツの再アップロードは 400（CID主キー衝突を500にしない）
#[tokio::test]
async fn test_upload_duplicate_content_rejected() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let boundary = "dup-boundary";

    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.jxl\"\r\nContent-Type: image/jxl\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&[0xFF, 0x0A, 0x01, 0x02, 0x03]);
    body.extend_from_slice(
        format!(
            "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"owner_hash\"\r\n\r\ntest_user\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"signature\"\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&[0u8; 256]);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let send = |app: Router| {
        let body = body.clone();
        let token = token.clone();
        async move {
            app.oneshot(with_peer(
                Request::post("/content/upload")
                    .header("authorization", format!("Bearer {token}"))
                    .header(
                        "content-type",
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap()
        }
    };

    let first = send(app.clone()).await;
    assert_eq!(
        first.status(),
        StatusCode::OK,
        "first upload should succeed"
    );

    let second = send(app.clone()).await;
    assert_eq!(
        second.status(),
        StatusCode::BAD_REQUEST,
        "duplicate upload must be rejected"
    );
}

/// 必須フィールド（file / owner_hash / signature）の欠落は 400 で拒否される
#[tokio::test]
async fn test_upload_rejects_missing_required_fields() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let boundary = "missing-required-fields";

    let file_part = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.jxl\"\r\nContent-Type: image/jxl\r\n\r\n\r\n"
    )
    .as_bytes()
    .to_vec();
    let owner_part = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"owner_hash\"\r\n\r\ntest_user\r\n"
    )
    .as_bytes()
    .to_vec();
    let mut signature_part =
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"signature\"\r\n\r\n")
            .as_bytes()
            .to_vec();
    signature_part.extend_from_slice(&[0u8; 256]);
    signature_part.extend_from_slice(b"\r\n");

    let build = |parts: [&[u8]; 2]| -> Vec<u8> {
        let mut body = Vec::new();
        for part in parts {
            body.extend_from_slice(part);
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    };

    let cases = [
        (
            build([&owner_part, &signature_part]),
            "Missing file",
            "file must be required",
        ),
        (
            build([&file_part, &signature_part]),
            "Missing owner_hash",
            "owner_hash must be required",
        ),
        (
            build([&file_part, &owner_part]),
            "Missing signature",
            "signature must be required",
        ),
    ];
    for (body, expected, context) in cases {
        let (status, response_body) = send_upload(&app, &token, boundary, body).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{context}: {response_body}"
        );
        assert!(
            response_body.contains(expected),
            "{context}: expected {expected:?} in {response_body}"
        );
    }
}

/// トークンの sub と owner_hash が不一致のアップロードは 401 で拒否される
#[tokio::test]
async fn test_upload_rejects_owner_mismatch() {
    let (app, db) = setup_app_with_db().await;
    // トークンは別の sub で発行し、owner_hash は test_user のまま送る。
    let token = generate_token(TEST_JWT_SECRET, "someone_else").await;
    let boundary = "owner-mismatch";
    let body = multipart_upload_body(boundary, &[0xFF, 0x0A, 0x01, 0x02], None);

    let (status, response_body) = send_upload(&app, &token, boundary, body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        response_body.contains("Token sub mismatch"),
        "client must receive the sub mismatch rejection: {response_body}"
    );

    let mut rows = db.query("SELECT COUNT(*) FROM contents", ()).await.unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 1,
        "a mismatched owner must not insert content (only QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g exists)"
    );
}

/// BAN 済みユーザーのアップロードは 403 で拒否される
#[tokio::test]
async fn test_upload_rejects_banned_user() {
    let (app, db) = setup_app_with_db().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    db.execute(
        "UPDATE users SET is_banned = TRUE WHERE user_hash = 'test_user'",
        (),
    )
    .await
    .unwrap();

    let boundary = "banned-user";
    let body = multipart_upload_body(boundary, &[0xFF, 0x0A, 0x01, 0x03], None);

    let (status, response_body) = send_upload(&app, &token, boundary, body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        response_body.contains("User is banned"),
        "client must receive the ban rejection: {response_body}"
    );
}

#[test]
fn test_age_validation_unit() {
    let policy = common::age::AgePolicy::default();
    assert!(validate_age(&policy, "2000-01-01", "JP").is_ok());
    assert!(validate_age(&policy, "2015-01-01", "JP").is_err());
}
