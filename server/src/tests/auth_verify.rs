use super::*;

#[tokio::test]
async fn test_auth_login_returns_nonce() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/login").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// R1-21: モック認証が無効な構成では /auth/login を公開しない。
#[tokio::test]
async fn test_auth_login_requires_mock_auth() {
    let (app, _db) = setup_app_with_options(Vec::new(), Duration::from_secs(15), false).await;
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/login").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn test_read_routes_require_authentication() {
    let paths = [
        "/content",
        "/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        "/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g/audit",
        "/transactions",
        "/mod/reports",
    ];

    for path in paths {
        let app = setup_app().await;
        let response = app
            .oneshot(with_peer(
                Request::get(path).body(Body::empty()).unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "Unauthenticated request to {path} must be rejected"
        );
    }
}

#[tokio::test]
async fn test_authenticated_user_can_list_contents() {
    let app = setup_app().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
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

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_auth_verify_authorized_with_token() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(verify_body("2000-01-01", "JP")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: VerifyResponse = serde_json::from_slice(&body_bytes).unwrap();
    assert!(body.authorized);
    assert!(body.token.is_some());
}

/// auth_verify 発行セッション（モック経路）にも sid が付与され、logout で即失効すること。
#[tokio::test]
async fn test_auth_verify_issued_session_sid_and_logout_revokes_it() {
    let app = setup_app().await;
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(verify_body("2000-01-01", "JP")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: VerifyResponse = serde_json::from_slice(&body_bytes).unwrap();
    let token = body.token.expect("auth_verify must issue a JWT");
    let claims = jsonwebtoken::decode::<Claims>(
        &token,
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    assert!(
        claims.sid.is_some(),
        "auth_verify-issued JWT must carry a sid so /auth/logout can revoke it"
    );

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
        StatusCode::UNAUTHORIZED,
        "the logged-out auth_verify JWT must be rejected"
    );
}

/// 同じ sid で logout を二重呼び出ししても 401 ではなく 200 を返す（冪等）。
#[tokio::test]
async fn test_logout_is_idempotent_for_revoked_sid() {
    let app = setup_app().await;
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(verify_body("2000-01-01", "JP")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: VerifyResponse = serde_json::from_slice(&body_bytes).unwrap();
    let token = body.token.expect("auth_verify must issue a JWT");

    // 2 回目の logout は既に失効済みの sid を送る。AuthExtractor の 401 に
    // ならず、ハンドラの冪等分岐で 200 が返ることを確認する。
    for attempt in 1..=2 {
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
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "logout attempt {attempt} must be idempotent for an already-revoked sid"
        );
    }

    // 二重 logout 後も失効自体は維持されている。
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

/// 開発用モック認証では nonce が必須で、再利用は拒否される。
#[tokio::test]
async fn test_mock_auth_nonce_is_single_use() {
    let app = setup_app().await;

    // /auth/login が発行した nonce を取得する。
    let login = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/login").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(login.into_body(), 4096).await.unwrap()).unwrap();
    let nonce = started["nonce"].as_str().unwrap().to_string();

    let body = serde_json::to_string(&VerifyRequest {
        presentation_token: "mock_token".to_string(),
        nonce: Some(nonce.clone()),
        public_key_der: None,
        birth_date: Some("2000-01-01".to_string()),
        country_code: Some("JP".to_string()),
        proof_of_possession: None,
        verified_claims: None,
    })
    .unwrap();
    let send = |body: String| {
        let app = app.clone();
        async move {
            app.oneshot(with_peer(
                Request::post("/auth/verify")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap()
            .status()
        }
    };

    // 1回目は成功（mock_token + public_key_der 無しは nonce 経由で通る）。
    assert_eq!(send(body.clone()).await, StatusCode::OK);
    // 同じ nonce の再利用は 400。
    assert_eq!(send(body).await, StatusCode::BAD_REQUEST);
}

/// nonce 欠落のリクエストは 400。
#[tokio::test]
async fn test_mock_auth_requires_nonce() {
    let app = setup_app().await;
    let body = json!({
        "presentation_token": "mock_token",
        "birth_date": "2000-01-01",
        "country_code": "JP",
    });
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// SEC-03: 18歳未満は 403
#[tokio::test]
async fn test_auth_verify_underage_forbidden() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(verify_body("2015-01-01", "JP")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

/// birth_date 欠落の認証要求は 400
#[tokio::test]
async fn test_auth_verify_missing_birth_date_rejected() {
    let app = setup_app().await;
    let body = json!({
        "presentation_token": "mock_token",
        "public_key_der": null,
        "country_code": "JP"
    });

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("birth_date is required"),
        "client must receive the missing-field rejection: {text}"
    );
}

/// country_code 欠落の認証要求は 400
#[tokio::test]
async fn test_auth_verify_missing_country_code_rejected() {
    let app = setup_app().await;
    let body = json!({
        "presentation_token": "mock_token",
        "public_key_der": null,
        "birth_date": "2000-01-01"
    });

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("country_code is required"),
        "client must receive the missing-field rejection: {text}"
    );
}

/// 解析不能な birth_date は署名検証より先に 400 で拒否される
#[tokio::test]
async fn test_auth_verify_rejects_malformed_birth_date() {
    let app = setup_app().await;

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(verify_body("not-a-date", "JP")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("Invalid birth_date"),
        "client must receive the malformed-date rejection: {text}"
    );
}

/// AUTH-02: 期限切れ JWT と exp 欠落トークンは 401 で拒否される。
#[tokio::test]
async fn test_expired_and_missing_exp_tokens_rejected() {
    let app = setup_app().await;

    // 期限切れ (exp が過去) のトークンを手組みで署名する。
    let expired = encode(
        &Header::default(),
        &json!({"sub": "test_user", "exp": 1u64}),
        &EncodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
    )
    .unwrap();
    // exp 欠落トークン（Claims の必須フィールドが無い）。
    let missing_exp = encode(
        &Header::default(),
        &json!({"sub": "test_user"}),
        &EncodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
    )
    .unwrap();

    for (name, token) in [("expired", expired), ("missing_exp", missing_exp)] {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::get("/content")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "case={name}");
    }
}

/// SEC-02: 無効な JPKI 署名でのアクセス拒否
#[tokio::test]
async fn test_invalid_jpki_signature_rejected() {
    let app = setup_app().await;
    let invalid_body = json!({
        "presentation_token": "invalid_signature_token",
        "public_key_der": null,
        "birth_date": "2000-01-01",
        "country_code": "JP"
    });

    let response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(invalid_body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    // 無効な署名は 401 または 400 で拒否される
    assert!(
        response.status() == StatusCode::UNAUTHORIZED
            || response.status() == StatusCode::BAD_REQUEST,
        "Invalid JPKI signature should be rejected"
    );
}

// ---- JPKI 所有証明（PoP）のテスト ----
//
// 補足: jpki.rs の `mod tests` 内にある `rsa_signing_key()` / `named_params()` は
// モジュール私的で sister module の `tests` から参照できない。そのため同じ
// 決定的 RNG (`TestRng`) と rcgen による CA 署名 RSA 2048 リーフで
// jpki.rs のフィクスチャを再現する。
// 純粋関数4件に加え、auth_verify のモック分岐を通すハンドラ経由4件を下記に置く。
// 実証明書経路 (verify_presentation) は信頼アンカーを要求するため、下のフィクスチャは
// 自作 CA をアンカーとして渡す。

/// CA 署名の RSA 2048 リーフ証明書を作り、`verify_presentation` 経由で
/// リーフの SPKI 公開鍵 DER を取り出す。署名用の秘密鍵も一緒に返す。
fn pop_test_ca_signed_leaf() -> (Vec<u8>, PrivateKey) {
    use rsa::pkcs8::EncodePrivateKey;

    let mut ca_rng = TestRng::new();
    let ca_private = PrivateKey::new(&mut ca_rng, 2048).expect("generate CA RSA 2048 key");
    let ca_pkcs8 = ca_private.to_pkcs8_der().expect("CA PKCS#8 DER");
    let ca_keypair = rcgen::KeyPair::try_from(ca_pkcs8.as_bytes()).expect("CA keypair");
    let mut ca_params =
        rcgen::CertificateParams::new(vec!["pop-ca.jpki.test".to_string()]).expect("CA params");
    let mut ca_dn = rcgen::DistinguishedName::new();
    ca_dn.push(rcgen::DnType::CommonName, "pop-ca");
    ca_params.distinguished_name = ca_dn;
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_keypair).expect("self-signed CA");

    let mut leaf_rng = TestRng::new();
    let leaf_private = PrivateKey::new(&mut leaf_rng, 2048).expect("generate leaf RSA 2048 key");
    let leaf_pkcs8 = leaf_private.to_pkcs8_der().expect("leaf PKCS#8 DER");
    let leaf_keypair = rcgen::KeyPair::try_from(leaf_pkcs8.as_bytes()).expect("leaf keypair");
    let mut leaf_params =
        rcgen::CertificateParams::new(vec!["pop-leaf.jpki.test".to_string()]).expect("leaf params");
    let mut leaf_dn = rcgen::DistinguishedName::new();
    leaf_dn.push(rcgen::DnType::CommonName, "pop-leaf");
    leaf_params.distinguished_name = leaf_dn;
    let leaf = leaf_params
        .signed_by(&leaf_keypair, &ca)
        .expect("CA-signed leaf");

    let cert_b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());
    let anchor = crate::jpki::TrustAnchor::from_der(ca.der().to_vec()).expect("trust anchor");
    let public_der = crate::jpki::verify_presentation(&cert_b64, None, false, Some(&anchor))
        .expect("CA-signed RSA 2048 leaf must be accepted");
    (public_der, leaf_private)
}

/// 秘密鍵で nonce に PKCS#1 v1.5 + SHA-256 署名する（テスト専用）。
fn pop_sign(private_key: &PrivateKey, nonce: &str) -> Vec<u8> {
    use rsa::pkcs1v15::SigningKey;
    use rsa::signature::{SignatureEncoding, Signer};
    let signing_key = SigningKey::<Sha256>::new(private_key.clone());
    signing_key.sign(nonce.as_bytes()).to_bytes().to_vec()
}

/// 正しい nonce + 署名で `Ok(())`。
#[test]
fn test_proof_of_possession_valid_signature() {
    let (public_der, private_key) = pop_test_ca_signed_leaf();
    let nonce = "nonce-r2-jpki-pop-001";
    let signature = pop_sign(&private_key, nonce);
    assert!(crate::jpki::verify_proof_of_possession(&public_der, nonce, &signature).is_ok());
}

/// 改ざん nonce では `Err`（署名は元 nonce のまま）。
#[test]
fn test_proof_of_possession_tampered_nonce_is_rejected() {
    let (public_der, private_key) = pop_test_ca_signed_leaf();
    let nonce = "nonce-r2-jpki-pop-002";
    let signature = pop_sign(&private_key, nonce);
    let err = crate::jpki::verify_proof_of_possession(&public_der, "tampered-nonce", &signature)
        .expect_err("tampered nonce must fail");
    assert!(
        matches!(&err, AppError::Unauthorized(msg) if msg.contains("signature is invalid")),
        "unexpected error: {err:?}"
    );
}

/// 別鍵で署名した値は `Err`。
#[test]
fn test_proof_of_possession_other_key_signature_is_rejected() {
    let (public_der, _leaf_private) = pop_test_ca_signed_leaf();
    let (_other_public_der, other_private) = pop_test_ca_signed_leaf();
    let nonce = "nonce-r2-jpki-pop-003";
    let signature = pop_sign(&other_private, nonce);
    let err = crate::jpki::verify_proof_of_possession(&public_der, nonce, &signature)
        .expect_err("signature from another key must fail");
    assert!(
        matches!(&err, AppError::Unauthorized(_)),
        "unexpected error: {err:?}"
    );
}

/// `ProofOfPossession` は nonce / signature を保持し、未知フィールドを拒否する。
#[test]
fn test_proof_of_possession_envelope_denies_unknown_fields() {
    use crate::jpki::ProofOfPossession;
    let valid = r#"{"nonce":"n","signature":"c2ln"}"#;
    let pop: ProofOfPossession = serde_json::from_str(valid).expect("valid PoP envelope");
    assert_eq!(pop.nonce, "n");
    assert_eq!(pop.signature, "c2ln");

    let unknown = r#"{"nonce":"n","signature":"c2ln","extra":1}"#;
    assert!(
        serde_json::from_str::<ProofOfPossession>(unknown).is_err(),
        "unknown fields must be denied"
    );
}

// ---- auth_verify のモック分岐を通す PoP 回帰テスト（4件・opt-in） ----

/// PoP envelope を組み立てる。署名は base64(STANDARD) で符号化する。
fn pop_envelope(nonce: &str, signature: &[u8]) -> crate::jpki::ProofOfPossession {
    crate::jpki::ProofOfPossession {
        nonce: nonce.to_string(),
        signature: base64::engine::general_purpose::STANDARD.encode(signature),
    }
}

/// ハンドラへ送る JSON を組み立てる。VerifyRequest の PoP フィールドは
/// Serialize 対象外のため、envelope はここで明示的に挿入する。
fn pop_verify_body(
    nonce: &str,
    public_key_der: Option<Vec<u8>>,
    proof_of_possession: Option<crate::jpki::ProofOfPossession>,
) -> String {
    let mut body = json!({
        "presentation_token": "mock_token",
        "nonce": nonce,
        "public_key_der": public_key_der,
        "birth_date": "2000-01-01",
        "country_code": "JP",
    });
    if let Some(pop) = proof_of_possession {
        body["proof_of_possession"] = json!({
            "nonce": pop.nonce,
            "signature": pop.signature,
        });
    }
    body.to_string()
}

/// 正しい nonce に対する署名を添えた PoP は 200。
#[tokio::test]
async fn test_auth_verify_pop_valid_signature_is_accepted() {
    let app = setup_app().await;
    let (public_der, private_key) = pop_test_ca_signed_leaf();
    let nonce = crate::issue_mock_nonce_for_test();
    let signature = pop_sign(&private_key, &nonce);
    let body = pop_verify_body(
        &nonce,
        Some(public_der),
        Some(pop_envelope(&nonce, &signature)),
    );
    assert_eq!(post_verify(&app, body).await.0, StatusCode::OK);
}

/// 署名対象 nonce の改ざん、および pop.nonce の改ざんは 401。
#[tokio::test]
async fn test_auth_verify_pop_tampered_nonce_is_rejected() {
    let app = setup_app().await;
    let (public_der, private_key) = pop_test_ca_signed_leaf();

    // (1) 署名は別文字列に対して作られ、pop.nonce は発行 nonce のまま。
    let nonce = crate::issue_mock_nonce_for_test();
    let signature = pop_sign(&private_key, "tampered-nonce");
    let body = pop_verify_body(
        &nonce,
        Some(public_der.clone()),
        Some(pop_envelope(&nonce, &signature)),
    );
    assert_eq!(post_verify(&app, body).await.0, StatusCode::UNAUTHORIZED);

    // (2) 署名は発行 nonce に対して正しいが、pop.nonce が改ざんされている。
    let nonce = crate::issue_mock_nonce_for_test();
    let signature = pop_sign(&private_key, &nonce);
    let body = pop_verify_body(
        &nonce,
        Some(public_der),
        Some(pop_envelope("tampered-nonce", &signature)),
    );
    assert_eq!(post_verify(&app, body).await.0, StatusCode::UNAUTHORIZED);
}

/// 別の秘密鍵で署名した PoP は 401。
#[tokio::test]
async fn test_auth_verify_pop_other_key_signature_is_rejected() {
    let app = setup_app().await;
    let (public_der, _leaf_private) = pop_test_ca_signed_leaf();
    let (_other_public_der, other_private) = pop_test_ca_signed_leaf();
    let nonce = crate::issue_mock_nonce_for_test();
    let signature = pop_sign(&other_private, &nonce);
    let body = pop_verify_body(
        &nonce,
        Some(public_der),
        Some(pop_envelope(&nonce, &signature)),
    );
    assert_eq!(post_verify(&app, body).await.0, StatusCode::UNAUTHORIZED);
}

/// PoP 省略時は従来どおり受理する（opt-in・後方互換）。
#[tokio::test]
async fn test_auth_verify_pop_is_opt_in() {
    let app = setup_app().await;
    let nonce = crate::issue_mock_nonce_for_test();
    let body = pop_verify_body(&nonce, None, None);
    assert_eq!(post_verify(&app, body).await.0, StatusCode::OK);
}

/// GOV-03: BAN ユーザーは再認証不可
#[tokio::test]
async fn test_banned_user_blocked_directly() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db).await;
    db.execute(
        "INSERT INTO users (user_hash, is_banned) VALUES ('banned_hash', TRUE)",
        (),
    )
    .await
    .unwrap();
    let result = ensure_user_not_banned(&db, "banned_hash").await;
    assert!(result.is_err());
}
