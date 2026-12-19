use super::*;

/// 秘密鍵 PEM から対応する公開鍵 PEM を導出する（テスト用）。
fn test_rsa_public_pem(private_pem: &str) -> String {
    use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey};
    let key = PrivateKey::from_pkcs8_pem(private_pem).expect("valid private key");
    key.to_public_key()
        .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
        .expect("public key PEM")
        .to_string()
}

/// RS256: 署名ヘッダに kid が入り、未知 kid のトークンは拒否される。
#[test]
fn test_jwt_rs256_kid_verification() {
    let pem = test_rsa_private_pem();
    let keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key");
    // セッション JWT の nbf 検証も OIDC 側と同じく明示有効（jsonwebtoken 既定は false）。
    assert!(
        keys.validation().validate_nbf,
        "session JWT must validate nbf"
    );
    let kid = keys
        .header()
        .kid
        .clone()
        .expect("RS256 header must carry kid");
    assert_eq!(kid.len(), 32, "kid is a 128-bit hex digest");

    let claims = Claims {
        sub: "kid_user".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };
    let token = encode(&keys.header(), &claims, keys.encoding_key()).expect("sign");
    let decoded: Claims = keys
        .decode(&token)
        .expect("verify with matching kid")
        .claims;
    assert_eq!(decoded.sub, "kid_user");

    let forged = crate::jwt::JwtKeys::from_rsa_private_key_pem(&test_rsa_private_pem())
        .expect("another RSA key");
    let mut header = forged.header();
    header.kid = Some("unknown-kid".to_string());
    let unknown = encode(&header, &claims, forged.encoding_key()).expect("sign with unknown kid");
    let result: Result<jsonwebtoken::TokenData<Claims>, String> = keys.decode(&unknown);
    assert!(
        result.is_err(),
        "unknown kid must be rejected (fail-closed)"
    );
}

/// RS256: ローテーション前に発行された kid 無しトークンも検証できる。
#[test]
fn test_jwt_rs256_accepts_legacy_token_without_kid() {
    let pem = test_rsa_private_pem();
    let keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key");
    let claims = Claims {
        sub: "legacy".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = None;
    let token = encode(&header, &claims, keys.encoding_key()).expect("sign without kid");
    let decoded: Claims = keys
        .decode(&token)
        .expect("legacy token must verify")
        .claims;
    assert_eq!(decoded.sub, "legacy");
}

/// RS256: JWT_REQUIRE_KID 有効時は kid 無しトークンを拒否する（fail-closed）。
#[test]
fn test_jwt_require_kid_rejects_legacy_token() {
    let pem = test_rsa_private_pem();
    let mut keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key");
    keys.set_require_kid(true);
    let claims = Claims {
        sub: "user".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };

    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = None;
    let legacy = encode(&header, &claims, keys.encoding_key()).expect("sign without kid");
    assert!(
        keys.decode::<Claims>(&legacy).is_err(),
        "kid-less tokens must be rejected when require_kid is enabled"
    );

    let with_kid = encode(&keys.header(), &claims, keys.encoding_key()).expect("sign with kid");
    let decoded: Claims = keys
        .decode(&with_kid)
        .expect("kid-bearing token must verify")
        .claims;
    assert_eq!(decoded.sub, "user");
}

#[test]
fn test_jwt_require_kid_rejects_hmac_configuration() {
    assert!(
        crate::jwt_keys_from_env(None, Some(TEST_JWT_SECRET.to_string()), None, true).is_err(),
        "HS256 issues no kid; requiring kid must be rejected at startup"
    );
}

/// RS256: 追加した旧公開鍵で署名されたトークンを検証できる。
#[test]
fn test_jwt_rs256_additional_verification_key() {
    let new_pem = test_rsa_private_pem();
    let old_pem = test_rsa_private_pem();
    let old_public = test_rsa_public_pem(&old_pem);
    // 引数 kid は公開鍵から導出した値と一致しなければならない（R2-SERVER）。
    let old_kid = crate::jwt::JwtKeys::kid_from_public_pem(&old_public).expect("derive old kid");
    let mut keys =
        crate::jwt::JwtKeys::from_rsa_private_key_pem(&new_pem).expect("new signing key");
    keys.add_verification_key(&old_kid, &old_public)
        .expect("register old public key");

    let old_keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&old_pem).expect("old key");
    let claims = Claims {
        sub: "during_rotation".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };
    let mut header = old_keys.header();
    header.kid = Some(old_kid);
    let token = encode(&header, &claims, old_keys.encoding_key()).expect("sign with old key");
    let decoded: Claims = keys.decode(&token).expect("old key must verify").claims;
    assert_eq!(decoded.sub, "during_rotation");

    // 署名鍵と同じ kid は登録できない。
    let duplicate = keys.header().kid.clone().unwrap();
    assert!(keys.add_verification_key(&duplicate, &old_public).is_err());
}

/// RS256: 秘密鍵から鍵一式を構築できる。
#[test]
fn test_jwt_keys_from_rsa_private_key() {
    let pem = test_rsa_private_pem();
    let keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key");
    assert_eq!(keys.algorithm_name(), "RS256");
    assert_eq!(keys.header().alg, jsonwebtoken::Algorithm::RS256);
}

/// RS256: 署名したトークンを同じ鍵で検証できる。
#[test]
fn test_jwt_rs256_roundtrip() {
    let pem = test_rsa_private_pem();
    let keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key");

    let claims = Claims {
        sub: "rs256_user".to_string(),
        exp: 10000000000,
        sid: Some("rs256_sid".to_string()),
        iat: None,
    };
    let token = encode(&keys.header(), &claims, keys.encoding_key()).expect("sign with RS256");
    let data = jsonwebtoken::decode::<Claims>(&token, keys.decoding_key(), &keys.validation())
        .expect("verify with RS256");
    assert_eq!(data.claims.sub, "rs256_user");
    assert_eq!(data.claims.sid.as_deref(), Some("rs256_sid"));
}

/// RS256: ヘッダの `alg` を HS256 に差し替えたトークンを拒否する。
/// 許可アルゴリズムは起動時に確定するため、混同攻撃が成立しない。
#[test]
fn test_jwt_rejects_algorithm_confusion() {
    let pem = test_rsa_private_pem();
    let keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key");

    let claims = Claims {
        sub: "attacker".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };
    // RS256 鍵のまま HS256 を宣言したトークンを作る。
    let mut header = Header::new(jsonwebtoken::Algorithm::HS256);
    header.kid = None;
    let forged = encode(&header, &claims, keys.encoding_key());
    match forged {
        // 鍵種別が合わないため署名自体が失敗する。
        Err(_) => {}
        Ok(token) => {
            let result =
                jsonwebtoken::decode::<Claims>(&token, keys.decoding_key(), &keys.validation());
            assert!(result.is_err(), "alg confusion must be rejected");
        }
    }
}

/// RS256: 公開 PEM を HMAC 秘密として署名した HS256 トークンを、
/// `decode()` の alg 不一致分岐で直接拒否する。
/// 既存の混同テストは RSA 署名鍵で HS256 署名しようとして署名自体が失敗し、
/// `decode()` の分岐を通っていなかったため、ここで明示的に通す。
#[test]
fn test_jwt_rejects_hs256_token_signed_with_public_pem() {
    let pem = test_rsa_private_pem();
    let public_pem = test_rsa_public_pem(&pem);
    let keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key");
    let claims = Claims {
        sub: "attacker".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };

    // 公開鍵は誰でも入手できるため、HMAC 秘密として使える。
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some(keys.header().kid.clone().expect("RS256 header kid"));
    let hmac_key = EncodingKey::from_secret(public_pem.as_bytes()).expect("HS256 encoding key");
    let token = encode(&header, &claims, &hmac_key).expect("sign HS256 with public PEM");

    let error = keys
        .decode::<Claims>(&token)
        .expect_err("RS256 verifier must reject an HS256 token");
    assert!(
        error.contains("unexpected JWT algorithm"),
        "the explicit algorithm check must reject before key selection: {error}"
    );
}

/// RS256: 1024 bit の鍵は鍵長要件を満たさず拒否する。
#[test]
fn test_jwt_rejects_short_rsa_key() {
    use rsa::pkcs8::EncodePrivateKey;
    let mut rng = TestRng::new();
    let weak = PrivateKey::new(&mut rng, 1024).expect("generate weak RSA key");
    let pem = weak
        .to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)
        .expect("encode weak key");
    assert!(crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).is_err());
}

/// 環境変数の選択: RSA 秘密鍵があれば RS256、無ければ HS256 を使う。
#[test]
fn test_jwt_keys_from_env_prefers_rsa() {
    let pem = test_rsa_private_pem();
    let keys = crate::jwt_keys_from_env(Some(pem), Some(TEST_JWT_SECRET.to_string()), None, false)
        .expect("RSA key wins");
    assert_eq!(keys.algorithm_name(), "RS256");

    let hmac = crate::jwt_keys_from_env(None, Some(TEST_JWT_SECRET.to_string()), None, false)
        .expect("HMAC fallback");
    assert_eq!(hmac.algorithm_name(), "HS256");

    assert!(crate::jwt_keys_from_env(None, None, None, false).is_err());

    // 不正な RSA PEM は、有効な JWT_SECRET があっても黙ってフォールバックしない。
    assert!(
        crate::jwt_keys_from_env(
            Some("not a pem".to_string()),
            Some(TEST_JWT_SECRET.to_string()),
            None,
            false,
        )
        .is_err(),
        "invalid RSA key must not be silently ignored when JWT_SECRET is present"
    );
}

/// `JWT_RSA_VERIFICATION_KEYS`（`jwt_keys_from_env` の verification_keys_json）
/// に旧公開鍵を登録すると、旧 kid 付きトークンが検証できる。
#[test]
fn test_jwt_keys_from_env_verification_keys_json_accepts_old_kid() {
    let new_pem = test_rsa_private_pem();
    let old_pem = test_rsa_private_pem();
    let old_public = test_rsa_public_pem(&old_pem);
    // kid は公開鍵から導出した値と一致させる（R2-SERVERの整合検査）。
    let old_kid = crate::jwt::JwtKeys::kid_from_public_pem(&old_public).expect("derive old kid");
    // 実コードと同じ kid -> SPKI 公開鍵 PEM の JSON オブジェクト。
    let map = std::collections::HashMap::from([(old_kid.clone(), old_public)]);
    let json = serde_json::to_string(&map).expect("serialize verification keys");

    let keys = crate::jwt_keys_from_env(Some(new_pem), None, Some(&json), false)
        .expect("register old public key from JSON");
    assert_eq!(keys.algorithm_name(), "RS256");

    let old_keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&old_pem).expect("old key");
    let claims = Claims {
        sub: "rotated_user".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };
    let mut header = old_keys.header();
    header.kid = Some(old_kid);
    let token = encode(&header, &claims, old_keys.encoding_key()).expect("sign with old key");
    let decoded: Claims = keys.decode(&token).expect("old kid must verify").claims;
    assert_eq!(decoded.sub, "rotated_user");
}

/// verification_keys_json: 不正な JSON / オブジェクト以外は起動時に拒否する。
#[test]
fn test_jwt_keys_from_env_verification_keys_json_rejects_invalid_json() {
    let error =
        crate::jwt_keys_from_env(Some(test_rsa_private_pem()), None, Some("{not-json"), false)
            .err()
            .expect("malformed JSON must be rejected");
    assert!(
        error.contains("must be a kid->PEM JSON object"),
        "got: {error}"
    );

    let error = crate::jwt_keys_from_env(Some(test_rsa_private_pem()), None, Some("[]"), false)
        .err()
        .expect("non-object JSON must be rejected");
    assert!(
        error.contains("must be a kid->PEM JSON object"),
        "got: {error}"
    );
}

/// verification_keys_json: 空 kid と 129 文字 kid は拒否する（1..=128）。
#[test]
fn test_jwt_keys_from_env_verification_keys_json_rejects_invalid_kid() {
    let public_pem = test_rsa_public_pem(&test_rsa_private_pem());
    for (kid, label) in [(String::new(), "empty"), ("k".repeat(129), "too long")] {
        let map = std::collections::HashMap::from([(kid, public_pem.clone())]);
        let json = serde_json::to_string(&map).expect("serialize kid->PEM map");
        let error =
            crate::jwt_keys_from_env(Some(test_rsa_private_pem()), None, Some(&json), false)
                .err()
                .expect("invalid kid must be rejected");
        assert!(
            error.contains("kid must be 1..=128 characters"),
            "{label}: {error}"
        );
    }
    // 長さは有効でも導出値と違う kid も拒否する（R2-SERVER）。
    let map = std::collections::HashMap::from([("different".to_string(), public_pem)]);
    let json = serde_json::to_string(&map).expect("serialize kid->PEM map");
    let error = crate::jwt_keys_from_env(Some(test_rsa_private_pem()), None, Some(&json), false)
        .err()
        .expect("mismatched kid must be rejected");
    assert!(error.contains("kid mismatch"), "{error}");
}

/// verification_keys_json: 不正な PEM は kid 付きエラーで拒否する。
#[test]
fn test_jwt_keys_from_env_verification_keys_json_rejects_invalid_pem() {
    let json = json!({ "0123456789abcdef0123456789abcdef": "not a PEM" }).to_string();
    let error = crate::jwt_keys_from_env(Some(test_rsa_private_pem()), None, Some(&json), false)
        .err()
        .expect("invalid PEM must be rejected");
    assert!(
        error.contains("JWT_RSA_VERIFICATION_KEYS[0123456789abcdef0123456789abcdef]"),
        "{error}"
    );
    assert!(error.contains("invalid RSA public key PEM"), "{error}");
}

/// verification_keys_json は RS256 専用。HS256 選択時は起動を拒否する。
#[test]
fn test_jwt_keys_from_env_rejects_verification_keys_json_with_hmac() {
    let error =
        crate::jwt_keys_from_env(None, Some(TEST_JWT_SECRET.to_string()), Some("{}"), false)
            .err()
            .expect("RSA verification keys are meaningless with HS256");
    assert!(error.contains("only valid with RS256"), "got: {error}");
}

/// `add_verification_key` の kid 長境界（1 / 128 受理、129 / 空 拒否）。
#[test]
fn test_jwt_add_verification_key_kid_bounds() {
    let signing_pem = test_rsa_private_pem();
    let old_public = test_rsa_public_pem(&test_rsa_private_pem());
    // kid は公開鍵から導出した値のみ受理する（導出値は SHA-256 先頭16バイトの hex）。
    let old_kid = crate::jwt::JwtKeys::kid_from_public_pem(&old_public).expect("derive old kid");
    let mut keys =
        crate::jwt::JwtKeys::from_rsa_private_key_pem(&signing_pem).expect("signing key");

    assert!(
        keys.add_verification_key(&old_kid, &old_public).is_ok(),
        "derived kid"
    );
    // 1 文字 kid は長さ范围是内だが、導出値と一致しないため拒否する。
    let error = keys
        .add_verification_key("k", &old_public)
        .expect_err("mismatched kid");
    assert!(error.contains("kid mismatch"), "got: {error}");
    let error = keys
        .add_verification_key(&"k".repeat(128), &old_public)
        .expect_err("128 char kid must not match the derived kid");
    assert!(error.contains("kid mismatch"), "got: {error}");

    let error = keys
        .add_verification_key(&"k".repeat(129), &old_public)
        .expect_err("129 char kid");
    assert!(error.contains("1..=128"), "got: {error}");
    let error = keys
        .add_verification_key("", &old_public)
        .expect_err("empty kid");
    assert!(error.contains("1..=128"), "got: {error}");
}

/// `add_verification_key` は重複 kid と不正 PEM を拒否する。
#[test]
fn test_jwt_add_verification_key_rejects_duplicate_and_invalid_pem() {
    let signing_pem = test_rsa_private_pem();
    let old_public = test_rsa_public_pem(&test_rsa_private_pem());
    let old_kid = crate::jwt::JwtKeys::kid_from_public_pem(&old_public).expect("derive old kid");
    let mut keys =
        crate::jwt::JwtKeys::from_rsa_private_key_pem(&signing_pem).expect("signing key");

    keys.add_verification_key(&old_kid, &old_public)
        .expect("register once");
    let error = keys
        .add_verification_key(&old_kid, &old_public)
        .expect_err("duplicate kid must be rejected");
    assert!(
        error.contains("duplicate verification key kid"),
        "got: {error}"
    );

    let error = keys
        .add_verification_key("bad", "not a PEM")
        .expect_err("invalid PEM must be rejected");
    assert!(error.contains("invalid RSA public key PEM"), "got: {error}");
}

/// `add_verification_key` は 1024 bit の弱い公開鍵を拒否する。
#[test]
fn test_jwt_add_verification_key_rejects_weak_key() {
    let mut rng = TestRng::new();
    let weak = PrivateKey::new(&mut rng, 1024).expect("generate weak RSA key");
    let weak_public = weak
        .to_public_key()
        .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
        .expect("encode weak public key")
        .to_string();
    let weak_kid = crate::jwt::JwtKeys::kid_from_public_pem(&weak_public).expect("derive weak kid");

    let mut keys = crate::jwt::JwtKeys::from_rsa_private_key_pem(&test_rsa_private_pem())
        .expect("signing key");
    let error = keys
        .add_verification_key(&weak_kid, &weak_public)
        .expect_err("1024-bit verification key must be rejected");
    assert!(error.contains("at least 2048 bits"), "got: {error}");
    assert!(error.contains("1024 bits"), "got: {error}");
}

/// `JWT_RSA_VERIFICATION_KEYS` に 1024 bit 公開鍵を設定すると起動に失敗する。
#[test]
fn test_jwt_keys_from_env_verification_keys_json_rejects_weak_key() {
    let mut rng = TestRng::new();
    let weak = PrivateKey::new(&mut rng, 1024).expect("generate weak RSA key");
    let weak_public = weak
        .to_public_key()
        .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
        .expect("encode weak public key")
        .to_string();
    let weak_kid = crate::jwt::JwtKeys::kid_from_public_pem(&weak_public).expect("derive weak kid");
    let map = std::collections::HashMap::from([(weak_kid.clone(), weak_public)]);
    let json = serde_json::to_string(&map).expect("serialize kid->PEM map");

    let error = crate::jwt_keys_from_env(Some(test_rsa_private_pem()), None, Some(&json), false)
        .err()
        .expect("weak verification key must fail startup");
    assert!(
        error.contains(&format!("JWT_RSA_VERIFICATION_KEYS[{weak_kid}]")),
        "got: {error}"
    );
    assert!(error.contains("at least 2048 bits"), "got: {error}");
}

/// `JWT_REQUIRE_KID` の env 解析（起動時ロジックを純粋関数化して検証）。
#[test]
fn test_jwt_require_kid_from_env_values() {
    assert!(!crate::jwt_require_kid_from_env(None), "unset is false");
    assert!(
        !crate::jwt_require_kid_from_env(Some("0")),
        "\"0\" is false"
    );
    assert!(
        !crate::jwt_require_kid_from_env(Some("false")),
        "\"false\" is false"
    );
    assert!(
        !crate::jwt_require_kid_from_env(Some("FALSE")),
        "comparison is case-insensitive"
    );
    assert!(crate::jwt_require_kid_from_env(Some("1")), "\"1\" is true");
    assert!(
        crate::jwt_require_kid_from_env(Some("true")),
        "\"true\" is true via the shared parse_bool_env"
    );
    assert!(
        crate::jwt_require_kid_from_env(Some(" TRUE ")),
        "trim and lowercase are preserved by the shared parser"
    );
    // 受理値外は fail-closed で false（起動時は bool_env_at_startup が拒否する）。
    for invalid in ["yes", "no", "", "maybe"] {
        assert!(
            !crate::jwt_require_kid_from_env(Some(invalid)),
            "invalid value must fail closed: {invalid:?}"
        );
    }

    // 非 UTF-8 は classify で NonUtf8 → bool_env_state が Invalid。
    // 起動時は bool_env_at_startup が固定文言で拒否し、生バイトは文言へ出ない。
    let non_utf8 = common::env::classify(Err::<String, _>(std::env::VarError::NotUnicode(
        std::ffi::OsString::from_vec(vec![0xff]),
    )));
    assert_eq!(non_utf8, common::env::EnvValue::NonUtf8);
    assert_eq!(
        common::env::bool_env_state(non_utf8.clone()),
        common::env::BoolEnvState::Invalid
    );
    assert_eq!(format!("{non_utf8:?}"), "NonUtf8");
}

/// RS256 選択時に短い JWT_SECRET が警告対象であること（警告条件を関数化して検証）。
#[test]
fn test_jwt_short_secret_warning_condition() {
    assert!(crate::should_warn_short_jwt_secret(Some("short")));
    assert!(!crate::should_warn_short_jwt_secret(Some(TEST_JWT_SECRET)));
    assert!(!crate::should_warn_short_jwt_secret(None));

    // 警告が出ても鍵選択は変わらず、RS256 が使われる（既存挙動の維持）。
    let keys = crate::jwt_keys_from_env(
        Some(test_rsa_private_pem()),
        Some("short".to_string()),
        None,
        false,
    )
    .expect("short JWT_SECRET does not block RS256 startup");
    assert_eq!(keys.algorithm_name(), "RS256");
}

/// RS256 の鍵で署名したセッショントークンが、認証済み API を通る。
#[tokio::test]
async fn test_authenticated_request_with_rs256_token() {
    let pem = test_rsa_private_pem();
    let keys =
        Arc::new(crate::jwt::JwtKeys::from_rsa_private_key_pem(&pem).expect("valid RSA key"));
    let claims = Claims {
        sub: "rs256_user".to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };
    let token = encode(&keys.header(), &claims, keys.encoding_key()).expect("sign with RS256");
    let (app, _db) = setup_app_with_jwt_keys(keys).await;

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
    // 未認証なら 401。RS256 トークンが受理された場合は 200。
    assert_eq!(response.status(), StatusCode::OK);
}
