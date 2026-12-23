use super::*;

/// DEC-02: 年齢判定の有効設定値は認証不要で常時公開される。
#[tokio::test]
async fn test_age_policy_endpoint_is_public() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::get("/policy/age").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["settings_always_public"], true);
    assert_eq!(json["default_minimum_age"], 21);
    assert_eq!(
        json["enforcement_mode"], "self_reported_dob_country",
        "default enforcement mode must be self-reported"
    );
    assert!(json["notes"].is_array());
}

#[tokio::test]
async fn test_age_policy_endpoint_exposes_only_non_secret_public_settings() {
    let app = setup_app().await;

    let response = app
        .oneshot(with_peer(
            Request::get("/policy/age").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "unexpected response body: {}",
        String::from_utf8_lossy(&body)
    );
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let obj = json
        .as_object()
        .expect("age policy response must be object");

    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "configuration_satisfied",
            "country_minimums",
            "default_minimum_age",
            "enforcement_mode",
            "notes",
            "require_explicit_configuration",
            "settings_always_public",
            "target_regions",
            "trusted_issuers",
        ],
        "public age policy endpoint must expose only non-secret policy settings"
    );

    // Defense-in-depth: ensure known secret/config-sensitive identifiers never appear.
    let body_text = String::from_utf8(body.to_vec()).unwrap().to_lowercase();
    for forbidden in [
        "jwt_secret",
        "jwt_rsa_private_key_pem",
        "oidc_client_secret",
        "payment_receiving_xpub",
        "pinata_jwt",
        "database_url",
        "db_token",
        "private_key",
        "client_secret",
        "xprv",
    ] {
        assert!(
            !body_text.contains(forbidden),
            "age policy response must not contain secret-like token: {forbidden}"
        );
    }
}

#[test]
fn test_age_policy_fail_closed_modes() {
    let today = chrono::Utc::now().date_naive();
    // 30年前相当の成人日付を使う（現在日基準で十分成人）
    let adult_birth = (today - chrono::Duration::days(365 * 30))
        .format("%Y-%m-%d")
        .to_string();

    let require_config = common::age::AgePolicy {
        require_explicit_configuration: true,
        ..common::age::AgePolicy::default()
    };
    let err = validate_age(&require_config, &adult_birth, "JP").unwrap_err();
    assert!(matches!(err, AppError::Forbidden(_)));

    let trusted_only = common::age::AgePolicy {
        enforcement_mode: common::age::AgeEnforcementMode::TrustedAttributeRequired,
        ..common::age::AgePolicy::default()
    };
    let err = validate_age(&trusted_only, &adult_birth, "JP").unwrap_err();
    assert!(matches!(err, AppError::Forbidden(_)));

    // 非 UTF-8 の AGE_* 値は「未設定」ではなく Invalid として起動拒否する。
    // VarError::NotUnicode の生バイト（0xff）は固定文言へ変換され、エコーされない。
    let err = common::age::AgePolicy::from_env_with(|name: &str| match name {
        "AGE_REQUIRE_EXPLICIT_CONFIGURATION" => Err(std::env::VarError::NotUnicode(
            std::ffi::OsString::from_vec(vec![0xff]),
        )),
        _ => Err(std::env::VarError::NotPresent),
    })
    .expect_err("non-UTF-8 age flag must be rejected");
    assert_eq!(
        err,
        "AGE_REQUIRE_EXPLICIT_CONFIGURATION must be a boolean (1/0/true/false)"
    );
    assert!(!err.contains('\u{fffd}'), "生バイトを文字列化しない: {err}");
}

/// DEC-01-01: 正常系。検証済み属性は自己申告の生年月日より優先され、成人として受理される。
#[tokio::test]
async fn test_verified_age_accepts_valid_signed_attribute_in_mock_path() {
    let (app, _db) = setup_verified_age_app(trusted_age_policy()).await;
    let nonce = crate::issue_mock_nonce_for_test();
    let (status, body) = post_verify(&app, verified_verify_body(&nonce, "jpki-test", "")).await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body}");
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["authorized"], true);

    // R2-USERHASH: issuer + signed_subject 由来の 64-hex で、旧 birthdate:country とは異なる。
    let user_hash = json["user_hash"]
        .as_str()
        .expect("user_hash must be issued on the verified path");
    assert_eq!(
        user_hash.len(),
        64,
        "user_hash must be a 64-character sha256 hex digest"
    );
    assert!(
        user_hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "user_hash must be hex only"
    );
    let legacy_hash = sha256_hex("2000-01-01:JP".as_bytes());
    assert_ne!(
        user_hash, legacy_hash,
        "legacy birthdate:country hash must not be reused"
    );

    // signed_subject を変えた2回目（別 nonce）で hash が変わる（pairwise 性）。
    let nonce2 = crate::issue_mock_nonce_for_test();
    let mut payload: serde_json::Value =
        serde_json::from_str(&verified_verify_body(&nonce2, "jpki-test", "")).unwrap();
    payload["verified_claims"]["attribute"]["signed_subject"] =
        serde_json::json!("age-over-20-pairwise");
    let (status, body2) = post_verify(&app, payload.to_string()).await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body2}");
    let json2: serde_json::Value = serde_json::from_str(&body2).unwrap();
    assert_ne!(
        json2["user_hash"].as_str(),
        Some(user_hash),
        "a different signed_subject must derive a different user_hash"
    );
}

/// DEC-01-02: 自己申告の混入拒否。自己申告フィールドは検証済み属性へ昇格しない。
#[tokio::test]
async fn test_verified_age_rejects_self_reported_fields_and_missing_claims() {
    let (app, _db) = setup_verified_age_app(trusted_age_policy()).await;

    // 信頼属性必須モードで verified_claims が無ければ、成人の自己申告でも 403。
    let (status, _) = post_verify(&app, verify_body("1990-01-01", "JP")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // verified_claims へ自己申告の birth_date / country_code を混ぜた JSON は
    // deny_unknown_fields の serde エラーとして axum が 422 を返す。
    let nonce = crate::issue_mock_nonce_for_test();
    let mut payload: serde_json::Value =
        serde_json::from_str(&verified_verify_body(&nonce, "jpki-test", "")).unwrap();
    payload["verified_claims"]["birth_date"] = serde_json::json!("2000-01-01");
    payload["verified_claims"]["country_code"] = serde_json::json!("JP");
    let (status, _) = post_verify(&app, payload.to_string()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// DEC-01-03: nonce 再利用拒否。既存 `MOCK_NONCES.remove()` の単回消費を再利用する。
#[tokio::test]
async fn test_verified_age_rejects_reused_nonce() {
    let (app, _db) = setup_verified_age_app(trusted_age_policy()).await;
    let nonce = crate::issue_mock_nonce_for_test();
    let body = verified_verify_body(&nonce, "jpki-test", "");
    let (status, _) = post_verify(&app, body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_verify(&app, body).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a consumed nonce must not be reusable"
    );

    // 年齢拒否（403）経路でも nonce が消費済みとなることを固定する。
    // nonce 消費が年齢判定より後ろへ戻ると、この再提示が 200 になり回帰を検出できる。
    let underage_nonce = crate::issue_mock_nonce_for_test();
    let underage_body = verified_verify_body(&underage_nonce, "jpki-test", "").replace(
        "\"birthdate\":\"2000-01-01\"",
        "\"birthdate\":\"2010-01-01\"",
    );
    let (status, _) = post_verify(&app, underage_body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "underage must be rejected");
    let (status, _) =
        post_verify(&app, verified_verify_body(&underage_nonce, "jpki-test", "")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "nonce must be consumed even when age verification rejects the request"
    );
}

/// DEC-01-04: 未許可 issuer 拒否。
#[tokio::test]
async fn test_verified_age_rejects_untrusted_issuer() {
    let (app, _db) = setup_verified_age_app(trusted_age_policy()).await;
    let nonce = crate::issue_mock_nonce_for_test();
    let (status, _) = post_verify(&app, verified_verify_body(&nonce, "attacker.example", "")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// DEC-01-05: audience 不一致拒否。OIDC 未設定時のフォールバックは空文字列。
#[tokio::test]
async fn test_verified_age_rejects_audience_mismatch() {
    let (app, _db) = setup_verified_age_app(trusted_age_policy()).await;
    let nonce = crate::issue_mock_nonce_for_test();
    let (status, _) = post_verify(
        &app,
        verified_verify_body(&nonce, "jpki-test", "other-client"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// DEC-01-06: allow_mock_auth 無効では verified_claims を受理しない。
#[tokio::test]
async fn test_verified_age_claims_rejected_when_mock_auth_disabled() {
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
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: trusted_age_policy(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    let app = build_router(state);
    let nonce = crate::issue_mock_nonce_for_test();
    let (status, _) = post_verify(&app, verified_verify_body(&nonce, "jpki-test", "")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// DEC-01-07: R1 item9。既定モードは自己申告のままで、信頼属性必須へ自動昇格しない。
#[tokio::test]
async fn test_verified_age_default_mode_keeps_self_reported() {
    let (app, _db) = setup_verified_age_app(common::age::AgePolicy::default()).await;
    let (status, body) = post_verify(&app, verify_body("1990-01-01", "JP")).await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body}");
}

/// TZ 解決の純粋関数テスト。UTC 16:00 は JST では翌日 01:00 になる。
#[test]
fn test_today_for_policy_uses_configured_local_timezone() {
    let now = chrono::DateTime::parse_from_rfc3339("2024-01-01T16:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let utc_day = chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    let jst_next_day = chrono::NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();

    assert_eq!(today_for_policy(now, None), utc_day);
    assert_eq!(today_for_policy(now, Some("UTC")), utc_day);
    assert_eq!(today_for_policy(now, Some("Etc/GMT+5")), utc_day);
    assert_eq!(today_for_policy(now, Some("Etc/GMT-9")), jst_next_day);
    assert_eq!(today_for_policy(now, Some(" Asia/Tokyo ")), jst_next_day);
    assert_eq!(today_for_policy(now, Some("Asia/Tokyo")), jst_next_day);
    // 未対応の TZ 名は現行どおり UTC にフォールバックする。
    assert_eq!(today_for_policy(now, Some("America/New_York")), utc_day);
    // 範囲外・数値なしの Etc/GMT はオフセット解決不可として UTC へフォールバックする。
    // doctor と同じ共有関数を直接検証し、境界（±25 / 数値なし）の差分が無いことを確認する。
    assert_eq!(crate::policy_utc_offset_hours(Some("Asia/Tokyo")), Some(9));
    assert_eq!(crate::policy_utc_offset_hours(Some("Etc/GMT-9")), Some(9));
    assert_eq!(crate::policy_utc_offset_hours(Some("Etc/GMT+5")), Some(-5));
    assert_eq!(crate::policy_utc_offset_hours(Some("Etc/GMT-25")), None);
    assert_eq!(crate::policy_utc_offset_hours(Some("Etc/GMT+25")), None);
    assert_eq!(crate::policy_utc_offset_hours(Some("Etc/GMT")), None);
    assert_eq!(today_for_policy(now, Some("Etc/GMT-25")), utc_day);
    assert_eq!(today_for_policy(now, Some("Etc/GMT+25")), utc_day);
    assert_eq!(today_for_policy(now, Some("Etc/GMT")), utc_day);
    // TZ 読込は common::env::read_env ベースの configured_tz に一本化されている。
    // プロセス環境を汚さず、read_env の分類と同じ結果になることを確認する。
    let configured = crate::configured_tz();
    let expected = match common::env::read_env("TZ") {
        common::env::EnvValue::Utf8(value) => Some(value),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
    };
    assert_eq!(configured, expected);
}

/// 年齢境界がローカルの「今日」で判定されることの回帰テスト。
#[test]
fn test_validate_age_at_uses_local_today_for_age_boundary() {
    let now = chrono::DateTime::parse_from_rfc3339("2024-01-01T16:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let policy = common::age::AgePolicy::default(); // 既定の最低年齢は 21 歳

    // 2003-01-02 生まれは JST の 2024-01-02 では 21 歳、UTC の 2024-01-01 では 20 歳。
    assert!(
        validate_age_at(&policy, "2003-01-02", "JP", now, Some("Asia/Tokyo")).is_ok(),
        "JST の翌日基準では成人として受理されること"
    );
    assert!(
        validate_age_at(&policy, "2003-01-02", "JP", now, Some("Etc/GMT-9")).is_ok(),
        "Etc/GMT-9 (UTC+9) でも同じ境界になること"
    );
    assert!(matches!(
        validate_age_at(&policy, "2003-01-02", "JP", now, Some("UTC")),
        Err(AppError::Forbidden(_))
    ));
}

#[tokio::test]
async fn test_content_audit_rejects_invalid_cid() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .oneshot(with_peer(
            Request::get("/content/bad-cid/audit")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// 不正な CID でのコンテンツ取得は 400
#[tokio::test]
async fn test_get_content_rejects_invalid_cid() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .oneshot(with_peer(
            Request::get("/content/bad-cid")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// 存在しない有効な CID はゲートウェイへ問い合わせる前に 404
#[tokio::test]
async fn test_get_content_missing_cid_returns_404() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .oneshot(with_peer(
            Request::get("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111V")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// GOV-02 / REQ: 通報中・却下コンテンツは CID を知っていても直接取得できない。
#[tokio::test]
async fn test_get_content_hides_reported_and_rejected() {
    for status in ["Reported", "Rejected"] {
        let (app, db) = setup_app_with_db().await;
        // 厳密形式検証を通過する有効な CIDv0 をステータスごとに使う。
        let cid = if status == "Reported" {
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111q"
        } else {
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111r"
        };
        db.execute(
            "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES (?, 'Illustration', 'test_user', 'unused', ?)",
            (cid, status),
        )
        .await
        .unwrap();
        let token = generate_token(TEST_JWT_SECRET, "test_user").await;
        let response = app
            .oneshot(with_peer(
                Request::get(format!("/content/{cid}"))
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "status={status} must not be directly retrievable"
        );
    }

    // IPFS I/O の間に status が Reported へ更新された場合も、取得開始時の
    // Approved 判定を使い回してバイトを返さない（レスポンス直前の再検証）。
    let body = b"mid-flight reported".to_vec();
    let checksum = sha256_hex(&body);
    let changed_cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111s";
    let gateway = MockGateway::start(MockResponse {
        status: StatusCode::OK,
        body,
        delay: Duration::from_millis(800),
        expected_cid: Some(changed_cid.to_string()),
        inflated_content_length: None,
    })
    .await;
    let (delayed_app, delayed_db) =
        setup_app_with_options(vec![gateway.template.clone()], Duration::from_secs(3), true).await;
    delayed_db
        .execute(
            "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES (?, 'Illustration', 'test_user', ?, 'Approved')",
            [changed_cid.to_string(), checksum],
        )
        .await
        .unwrap();
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let updater_db = Arc::clone(&delayed_db);
    let updater_cid = changed_cid.to_string();
    let updater = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        updater_db
            .execute(
                "UPDATE contents SET status = 'Reported' WHERE cid = ?",
                [updater_cid],
            )
            .await
            .unwrap();
    });
    let response = delayed_app
        .oneshot(with_peer(
            Request::get(format!("/content/{changed_cid}"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    updater.await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "status changed during IPFS I/O must not be served with the stale Approved decision"
    );
}

#[tokio::test]
async fn test_payment_order_rejects_invalid_order_id_format() {
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) =
        setup_app_with_payments("0x1111111111111111111111111111111111111111", verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .oneshot(with_peer(
            Request::get("/payments/orders/not-a-uuid")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}
