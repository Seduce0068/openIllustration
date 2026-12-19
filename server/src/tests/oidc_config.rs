use super::*;

// --- OIDC 起動時設定の fail-closed と境界値（from_env_with による依存注入） ---

/// `OidcState::from_env_with` に渡す必須 7 変数のベースライン。
fn oidc_required_env() -> std::collections::BTreeMap<String, String> {
    [
        ("OIDC_ISSUER", "https://issuer.example.jp"),
        ("OIDC_CLIENT_ID", "client-123"),
        ("OIDC_CLIENT_SECRET", "secret-456"),
        ("OIDC_REDIRECT_URI", "https://app.example.jp/auth/callback"),
        (
            "OIDC_AUTHORIZATION_ENDPOINT",
            "https://issuer.example.jp/authorize",
        ),
        ("OIDC_TOKEN_ENDPOINT", "https://issuer.example.jp/token"),
        ("OIDC_JWKS_URI", "https://issuer.example.jp/jwks"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect()
}

/// 文字列マップを `std::env::var` と同じ Result 契約で読む共通ヘルパ。
///
/// `non_utf8` に変数名を入れると `Err(VarError::NotUnicode(...))` を注入する。
/// 注入した生バイトは診断・エラー文言へ一切渡さず、固定文言のみを検証する。
fn result_lookup<'a>(
    env: &'a std::collections::BTreeMap<String, String>,
    non_utf8: &'a [&'a str],
) -> impl Fn(&str) -> Result<String, std::env::VarError> + 'a {
    move |name| {
        if non_utf8.contains(&name) {
            Err(std::env::VarError::NotUnicode(
                std::ffi::OsString::from_vec(vec![0xff]),
            ))
        } else {
            env.get(name).cloned().ok_or(std::env::VarError::NotPresent)
        }
    }
}

/// 必須 7 変数が揃えば OIDC が有効化され、値がそのまま設定へ反映される。
#[test]
fn test_oidc_from_env_with_all_required_present() {
    let env = oidc_required_env();
    let state = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
        .expect("valid optional OIDC values")
        .expect("all required OIDC variables present must enable the provider");
    let config = state.config();
    assert_eq!(config.issuer, "https://issuer.example.jp");
    assert_eq!(config.client_id, "client-123");
    assert_eq!(config.client_secret, "secret-456");
    assert_eq!(config.redirect_uri, "https://app.example.jp/auth/callback");
    assert_eq!(
        config.authorization_endpoint,
        "https://issuer.example.jp/authorize"
    );
    assert_eq!(config.token_endpoint, "https://issuer.example.jp/token");
    assert_eq!(config.jwks_uri, "https://issuer.example.jp/jwks");
    assert_eq!(config.scopes, "openid", "scopes の既定値は openid");
    assert!(config.cookie_secure, "cookie_secure の既定値は true");
}

/// 必須変数を 1 つでも欠くと None（fail-closed）。7 通りすべてを確認する。
#[test]
fn test_oidc_from_env_with_missing_required_variable_fails_closed() {
    const REQUIRED: [&str; 7] = [
        "OIDC_ISSUER",
        "OIDC_CLIENT_ID",
        "OIDC_CLIENT_SECRET",
        "OIDC_REDIRECT_URI",
        "OIDC_AUTHORIZATION_ENDPOINT",
        "OIDC_TOKEN_ENDPOINT",
        "OIDC_JWKS_URI",
    ];
    for missing in REQUIRED {
        let mut env = oidc_required_env();
        env.remove(missing);
        assert!(
            crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
                .expect("no invalid optional values")
                .is_none(),
            "missing {missing} must disable OIDC (fail-closed)"
        );
    }
}

/// 必須変数が Some でも trim 後に空文字なら Err（設定値はエコーしない）。
/// 空の client_id / client_secret では認証が黙って機能不全になるため fail-closed。
#[test]
fn test_oidc_from_env_with_empty_required_values_rejected() {
    const EMPTY_VALUE_ERROR: &str = "OIDC configuration values must not be empty";
    for key in ["OIDC_CLIENT_ID", "OIDC_CLIENT_SECRET"] {
        for raw in ["", "   ", "\t\n"] {
            let mut env = oidc_required_env();
            env.insert(key.to_string(), raw.to_string());
            let err = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
                .err()
                .unwrap_or_else(|| panic!("empty {key} (raw={raw:?}) must be rejected"));
            // 固定文言なので設定値（秘密情報を含む）は一切含まれない。
            assert_eq!(err, EMPTY_VALUE_ERROR, "key={key}, raw={raw:?}");
        }
    }

    // 有値なら有効化される（空文字検証が正常値を誤って拒否しないこと）。
    let env = oidc_required_env();
    let state = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
        .expect("valid OIDC configuration")
        .expect("all required variables present");
    assert_eq!(state.config().client_id, "client-123");
    assert_eq!(state.config().client_secret, "secret-456");

    // 未設定（None）が 1 つでもあれば、別の変数が空でも Ok(None) 契約を維持する。
    let mut env = oidc_required_env();
    env.insert("OIDC_CLIENT_SECRET".to_string(), String::new());
    env.remove("OIDC_JWKS_URI");
    assert!(
        crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .expect("empty value with a missing required variable must not be an Err")
            .is_none(),
        "missing required variable must disable OIDC (Ok(None))"
    );

    // 非 UTF-8 の必須値は「未設定」ではなく不正値として起動拒否する。
    // 生バイトは固定文言へ変換され、エラーには一切現れない。
    const NON_UTF8_ERROR: &str = "OIDC configuration values must be valid UTF-8";
    let env = oidc_required_env();
    let err = crate::oidc::OidcState::from_env_with(result_lookup(&env, &["OIDC_CLIENT_SECRET"]))
        .err()
        .expect("non-UTF-8 required value must be rejected");
    assert_eq!(err, NON_UTF8_ERROR);
    assert!(!err.contains('\u{fffd}'), "生バイトを文字列化しない: {err}");
}

/// ClockSkew: 既定 60、1..=300 のみ受け付け、範囲外・不正値は既定へ戻す。
#[test]
fn test_oidc_from_env_with_clock_skew_boundaries() {
    let assert_skew = |value: Option<&str>, expected: u64| {
        let mut env = oidc_required_env();
        if let Some(value) = value {
            env.insert("OIDC_CLOCK_SKEW_SECS".to_string(), value.to_string());
        }
        let state = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .expect("valid OIDC configuration")
            .expect("required variables are present");
        assert_eq!(
            state.config().clock_skew_secs,
            expected,
            "OIDC_CLOCK_SKEW_SECS={value:?}"
        );
    };
    assert_skew(None, 60);
    assert_skew(Some("1"), 1);
    assert_skew(Some("60"), 60);
    assert_skew(Some("300"), 300);
    // 範囲外（0 / 301 / u64::MAX）は既定値へフォールバック。
    assert_skew(Some("0"), 60);
    assert_skew(Some("301"), 60);
    assert_skew(Some("18446744073709551615"), 60);
    // u64 に収まらない / 負数 / 空 / 非数値は既定値へフォールバック。
    assert_skew(Some("18446744073709551616"), 60);
    assert_skew(Some("-1"), 60);
    assert_skew(Some(""), 60);
    assert_skew(Some("abc"), 60);
}

/// max_auth_age: 正の整数は保持、0 / 負 / 非数値 / オーバーフローは Err（起動拒否）。
/// 不正値を捨てて「検証しない」にすると auth_time / max_age 検証が黙って無効化されるため、
/// fail-closed にする（R2 / OIDC assurance）。
#[test]
fn test_oidc_from_env_with_max_auth_age_boundaries() {
    let parse_age = |value: Option<&str>| {
        let mut env = oidc_required_env();
        if let Some(value) = value {
            env.insert("OIDC_MAX_AUTH_AGE_SECS".to_string(), value.to_string());
        }
        crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
    };

    // 未設定は「検証しない」（後方互換）。
    assert_eq!(
        *parse_age(None)
            .expect("valid OIDC configuration")
            .expect("required variables are present")
            .config()
            .max_auth_age_secs
            .lock()
            .unwrap(),
        None
    );

    // 正の整数（境界 1 / 通常値）はそのまま保持する。
    // u64::MAX は MAX_AUTH_AGE_MAX_SECS 超過のため下の拒否側へ移す。
    for (raw, expected) in [("1", 1), ("900", 900)] {
        let state = parse_age(Some(raw))
            .expect("valid OIDC configuration")
            .expect("required variables are present");
        assert_eq!(
            *state.config().max_auth_age_secs.lock().unwrap(),
            Some(expected),
            "OIDC_MAX_AUTH_AGE_SECS={raw}"
        );
    }

    // 不正値と上限超過は Err。None にフォールバックして検証を黙って無効化してはならない。
    for raw in [
        "0",
        "-1",
        "abc",
        "",
        "18446744073709551615", // u64::MAX: 上限 2592000 秒を超過
        "18446744073709551616", // オーバーフロー
    ] {
        let err = parse_age(Some(raw))
            .err()
            .expect("invalid OIDC_MAX_AUTH_AGE_SECS must be rejected");
        assert!(
            err.contains("OIDC_MAX_AUTH_AGE_SECS"),
            "error must identify the invalid variable: {err}"
        );
    }

    // 非 UTF-8 も「未設定」ではなく不正値として起動拒否し、auth_time/max_age 検証を
    // 黙って無効化しない。生バイトや置換文字は固定文言へ一切含まれない。
    let env = oidc_required_env();
    let err =
        crate::oidc::OidcState::from_env_with(result_lookup(&env, &["OIDC_MAX_AUTH_AGE_SECS"]))
            .err()
            .expect("non-UTF-8 OIDC_MAX_AUTH_AGE_SECS must be rejected");
    assert!(
        err.contains("must be valid UTF-8"),
        "unexpected error: {err}"
    );
    assert!(
        !err.contains('\u{fffd}'),
        "replacement char must not leak: {err}"
    );
}

/// required_acr / required_amr: カンマ区切りを trim し空要素を除く。
#[test]
fn test_oidc_from_env_with_required_acr_amr_normalization() {
    let assert_lists =
        |acr: Option<&str>, amr: Option<&str>, expected_acr: &[&str], expected_amr: &[&str]| {
            let mut env = oidc_required_env();
            if let Some(acr) = acr {
                env.insert("OIDC_REQUIRED_ACR".to_string(), acr.to_string());
            }
            if let Some(amr) = amr {
                env.insert("OIDC_REQUIRED_AMR".to_string(), amr.to_string());
            }
            let state = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
                .expect("valid OIDC configuration")
                .expect("required variables are present");
            let config = state.config();
            assert_eq!(
                config.required_acr.lock().unwrap().as_slice(),
                expected_acr,
                "OIDC_REQUIRED_ACR={acr:?}"
            );
            assert_eq!(
                config.required_amr.lock().unwrap().as_slice(),
                expected_amr,
                "OIDC_REQUIRED_AMR={amr:?}"
            );
        };
    assert_lists(None, None, &[], &[]);
    assert_lists(Some(""), Some(""), &[], &[]);
    assert_lists(Some("   "), None, &[], &[]);
    assert_lists(
        Some(" urn:acr:1, , urn:acr:2 ,"),
        Some(" pwd , otp "),
        &["urn:acr:1", "urn:acr:2"],
        &["pwd", "otp"],
    );
}

/// オプション値の既定と cookie_secure の真偽判定（1/true と 0/false のみ、他は拒否）。
#[test]
fn test_oidc_from_env_with_optional_defaults_and_cookie_secure() {
    let assert_cookie = |value: Option<&str>, expected: bool| {
        let mut env = oidc_required_env();
        env.insert("OIDC_SCOPES".to_string(), "openid profile".to_string());
        if let Some(value) = value {
            env.insert("OIDC_COOKIE_SECURE".to_string(), value.to_string());
        }
        let state = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .expect("valid OIDC configuration")
            .expect("required variables are present");
        assert_eq!(state.config().scopes, "openid profile");
        assert_eq!(
            state.config().cookie_secure,
            expected,
            "OIDC_COOKIE_SECURE={value:?}"
        );
    };
    assert_cookie(None, true);
    assert_cookie(Some("0"), false);
    assert_cookie(Some("false"), false);
    assert_cookie(Some("FALSE"), false);
    assert_cookie(Some("1"), true);
    // 受理値外（空文字）は fail-closed で起動拒否。固定文言で値はエコーしない。
    const INVALID: &str = "OIDC_COOKIE_SECURE must be one of 1/true/0/false";
    for raw in ["", "yes", "no"] {
        let mut env = oidc_required_env();
        env.insert("OIDC_COOKIE_SECURE".to_string(), raw.to_string());
        let error = match crate::oidc::OidcState::from_env_with(result_lookup(&env, &[])) {
            Err(error) => error,
            Ok(_) => panic!("invalid OIDC_COOKIE_SECURE must be rejected: raw={raw:?}"),
        };
        // 固定文言との完全一致により、入力値がエコーされていないことを検証する。
        assert_eq!(error, INVALID, "raw={raw:?}");
    }
}

/// OIDC エンドポイント URL: https 必須、mock 時のみ localhost の http を許容。
/// エラー文言は固定で設定値を含まない（情報漏洩を防ぐ）。
#[test]
fn test_oidc_from_env_with_endpoint_url_scheme_validation() {
    const ENDPOINT_KEYS: [&str; 5] = [
        "OIDC_ISSUER",
        "OIDC_REDIRECT_URI",
        "OIDC_AUTHORIZATION_ENDPOINT",
        "OIDC_TOKEN_ENDPOINT",
        "OIDC_JWKS_URI",
    ];
    const INVALID_URL_ERROR: &str = "OIDC endpoints must be https (http is allowed only for localhost when ALLOW_MOCK_AUTH is enabled)";

    // 有効な https（4 エンドポイント + redirect_uri）は有効化される。
    let env = oidc_required_env();
    assert!(
        crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .expect("all endpoints are https")
            .is_some(),
        "valid https endpoints must enable OIDC"
    );

    // 本番相当（ALLOW_MOCK_AUTH 未設定）では http はどの変数でも拒否。
    for key in ENDPOINT_KEYS {
        let mut env = oidc_required_env();
        env.insert(
            key.to_string(),
            "http://issuer.example.jp/endpoint".to_string(),
        );
        let err = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .err()
            .expect("http endpoint must be rejected in production mode");
        assert_eq!(err, INVALID_URL_ERROR);
        assert!(
            !err.contains("issuer.example.jp"),
            "error must not echo the value"
        );
    }

    // mock 有効（1 / true / TRUE）なら localhost 系の http のみ許容。
    for flag in ["1", "true", "TRUE"] {
        for host in ["localhost", "127.0.0.1", "[::1]"] {
            let mut env = oidc_required_env();
            for key in ENDPOINT_KEYS {
                env.insert(key.to_string(), format!("http://{host}/endpoint"));
            }
            env.insert("ALLOW_MOCK_AUTH".to_string(), flag.to_string());
            assert!(
                crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
                    .expect("localhost http is allowed in mock mode")
                    .is_some(),
                "ALLOW_MOCK_AUTH={flag}, host={host} must be accepted"
            );
        }
    }

    // mock が有効でもリモートの http は拒否（値をエコーしない）。
    let mut env = oidc_required_env();
    env.insert("ALLOW_MOCK_AUTH".to_string(), "1".to_string());
    env.insert(
        "OIDC_ISSUER".to_string(),
        "http://remote.example.jp/issuer".to_string(),
    );
    let err = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
        .err()
        .expect("remote http must be rejected even in mock mode");
    assert_eq!(err, INVALID_URL_ERROR);
    assert!(
        !err.contains("remote.example.jp"),
        "error must not echo the value"
    );

    // 受理値の偽（0 / false）では localhost の http も拒否。
    for flag in ["0", "false"] {
        let mut env = oidc_required_env();
        env.insert("ALLOW_MOCK_AUTH".to_string(), flag.to_string());
        for key in ENDPOINT_KEYS {
            env.insert(key.to_string(), "http://localhost/endpoint".to_string());
        }
        let err = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .err()
            .expect("ALLOW_MOCK_AUTH={flag} must not allow http");
        assert_eq!(err, INVALID_URL_ERROR);
    }

    // 受理値外（空 / yes）は共通 parse_bool_env で拒否し、固定文言の起動エラーを返す。
    const INVALID_BOOL: &str = "ALLOW_MOCK_AUTH must be one of 1/true/0/false";
    for flag in ["", "yes"] {
        let mut env = oidc_required_env();
        env.insert("ALLOW_MOCK_AUTH".to_string(), flag.to_string());
        for key in ENDPOINT_KEYS {
            env.insert(key.to_string(), "http://localhost/endpoint".to_string());
        }
        let err = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .err()
            .expect("invalid ALLOW_MOCK_AUTH must be rejected");
        assert_eq!(err, INVALID_BOOL, "flag={flag:?}");
    }

    // パース不能・不正スキームも拒否し、設定値をエコーしない。
    for raw in ["not a url", "", "ftp://localhost/issuer", "https://"] {
        let mut env = oidc_required_env();
        env.insert("OIDC_ISSUER".to_string(), raw.to_string());
        let err = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
            .err()
            .expect("invalid URL must be rejected");
        assert_eq!(err, INVALID_URL_ERROR);
        if !raw.is_empty() {
            assert!(!err.contains(raw), "error must not echo the invalid value");
        }
    }
}

/// 抽出した is_valid_oidc_endpoint の直接境界テスト。
/// doctor と from_env_with が同じ判定を共有していることを固定する。
#[test]
fn test_is_valid_oidc_endpoint_host_boundaries() {
    // https は mock 有無にかかわらず有効。
    for allow_mock_auth in [false, true] {
        assert!(crate::oidc::is_valid_oidc_endpoint(
            "https://issuer.example.jp/issuer",
            allow_mock_auth
        ));
    }

    // 本番では http は不可。
    assert!(!crate::oidc::is_valid_oidc_endpoint(
        "http://issuer.example.jp/issuer",
        false
    ));

    // mock 時は localhost 系のみ http を許容。
    for host in ["localhost", "127.0.0.1", "[::1]", "::1"] {
        let url = if host == "::1" {
            "http://[::1]/endpoint".to_string()
        } else {
            format!("http://{host}/endpoint")
        };
        assert!(
            crate::oidc::is_valid_oidc_endpoint(&url, true),
            "host={host}"
        );
    }

    // mock 時でもリモート http と不正 URL は不可。
    assert!(!crate::oidc::is_valid_oidc_endpoint(
        "http://remote.example.jp/issuer",
        true
    ));
    for raw in ["not a url", "", "ftp://localhost/issuer", "https://"] {
        assert!(!crate::oidc::is_valid_oidc_endpoint(raw, true), "raw={raw}");
    }

    // R2-AUTH: userinfo を含む URL はスキーム・mock 設定にかかわらず拒否する。
    // username のみ / username+password / password のみの3形を固定する。
    for raw in [
        "https://user@issuer.example.jp/issuer",
        "https://user:pass@issuer.example.jp/issuer",
        "https://:pass@issuer.example.jp/issuer",
        "http://user@localhost/issuer",
        "http://user:pass@127.0.0.1/issuer",
    ] {
        for allow_mock_auth in [false, true] {
            assert!(
                !crate::oidc::is_valid_oidc_endpoint(raw, allow_mock_auth),
                "userinfo must be rejected: raw={raw}, mock={allow_mock_auth}"
            );
        }
    }
}

// --- 共通 OIDC バリデータ（validate_oidc_config_with） -----------------------

/// 必須変数の有無・空値・ハードエラーを `OidcState` なしで判定できる。
#[test]
fn test_validate_oidc_config_with_required_and_hard_errors() {
    let env = oidc_required_env();
    let result: crate::OidcConfigValidation =
        crate::validate_oidc_config_with(result_lookup(&env, &[]));
    assert!(result.enabled);
    assert!(result.required_present);
    assert!(result.hard_errors.is_empty());
    assert!(result.cookie_secure);
    assert_eq!(result.clock_skew_secs, 60);
    assert_eq!(result.max_auth_age_secs, None);
    assert_eq!(result.acr_amr_present, (false, false));

    // 必須変数が欠けると enabled=false（from_env_with の Ok(None) と同じ条件）。
    let mut partial = oidc_required_env();
    partial.remove("OIDC_JWKS_URI");
    let result = crate::validate_oidc_config_with(result_lookup(&partial, &[]));
    assert!(!result.enabled);
    assert!(!result.required_present);

    // Some でも trim 後に空文字なら required_present=false（production 警告へ渡す値）。
    // 7 変数はすべて設定されているため enabled は真のまま。
    let mut empty = oidc_required_env();
    empty.insert("OIDC_CLIENT_SECRET".to_string(), String::new());
    let result = crate::validate_oidc_config_with(result_lookup(&empty, &[]));
    assert!(result.enabled);
    assert!(!result.required_present);
    assert_eq!(
        result.hard_errors,
        vec!["OIDC configuration values must not be empty"]
    );

    // 空文字と欠落が同時にある場合は Ok(None) 側が優先される。
    let mut empty_and_missing = oidc_required_env();
    empty_and_missing.insert("OIDC_CLIENT_SECRET".to_string(), String::new());
    empty_and_missing.remove("OIDC_JWKS_URI");
    let result = crate::validate_oidc_config_with(result_lookup(&empty_and_missing, &[]));
    assert!(!result.enabled);
    assert!(!result.required_present);
    assert!(result.hard_errors.is_empty());

    // 非 UTF-8 の必須値は値が存在するため enabled=true の不正値として扱い、
    // 固定文言をハードエラーへ積む（生バイトは保持・露出しない）。
    const NON_UTF8_ERROR: &str = "OIDC configuration values must be valid UTF-8";
    let result = crate::validate_oidc_config_with(result_lookup(&env, &["OIDC_CLIENT_SECRET"]));
    assert!(result.enabled, "値が存在するため enabled は真");
    assert!(!result.required_present, "不正値は充足扱いにしない");
    assert_eq!(result.hard_errors, vec![NON_UTF8_ERROR]);

    // 保証レベル強制（acr/amr/scopes）と clock skew の NonUtf8 も
    // 「未設定」へ倒さず固定文言で起動拒否する（fail-open 防止）。
    for name in [
        "OIDC_REQUIRED_ACR",
        "OIDC_REQUIRED_AMR",
        "OIDC_SCOPES",
        "OIDC_CLOCK_SKEW_SECS",
    ] {
        let validated =
            crate::validate_oidc_config_with(result_lookup(&env, &["OIDC_CLIENT_SECRET", name]));
        let errors = format!("{:?}", validated.hard_errors);
        assert!(
            validated.hard_errors.contains(&NON_UTF8_ERROR),
            "{name} の NonUtf8 が harg_errors に積まれない: {errors}"
        );
        assert!(!errors.contains("0xff"), "生バイトが露出: {errors}");
    }
}

/// ハードエラーは固定文言のみで、秘密値も設定値も保持・露出しない。
#[test]
fn test_validate_oidc_config_with_errors_are_fixed_and_secret_free() {
    const OIDC_SECRET: &str = "oidc-super-secret-value-1234567890-abcdef";
    const REMOTE_URL: &str = "http://remote-secret.example.jp/issuer";
    let mut env = oidc_required_env();
    env.insert("OIDC_CLIENT_SECRET".to_string(), OIDC_SECRET.to_string());
    env.insert("OIDC_ISSUER".to_string(), REMOTE_URL.to_string());
    env.insert("OIDC_MAX_AUTH_AGE_SECS".to_string(), "0".to_string());
    let result = crate::validate_oidc_config_with(result_lookup(&env, &[]));

    assert_eq!(
        result.hard_errors,
        vec![
            "OIDC endpoints must be https (http is allowed only for localhost when ALLOW_MOCK_AUTH is enabled)",
            "OIDC_MAX_AUTH_AGE_SECS must be greater than 0",
        ]
    );
    let debug = format!("{result:?}");
    assert!(!debug.contains(OIDC_SECRET), "秘密値が露出: {debug}");
    assert!(!debug.contains(REMOTE_URL), "設定値が露出: {debug}");
    for error in &result.hard_errors {
        assert!(!error.contains(OIDC_SECRET));
        assert!(!error.contains(REMOTE_URL));
    }

    // R2-AUTH: userinfo を含む URL も同じ固定文言で起動拒否になる。
    // 秘密情報（userinfo の値）は一切エコーしない。
    const USERINFO_SECRET: &str = "embedded-user-secret";
    let mut userinfo_env = oidc_required_env();
    userinfo_env.insert(
        "OIDC_ISSUER".to_string(),
        format!("https://{USERINFO_SECRET}@issuer.example.jp/issuer"),
    );
    let userinfo_result = crate::validate_oidc_config_with(result_lookup(&userinfo_env, &[]));
    assert_eq!(
        userinfo_result.hard_errors,
        vec![
            "OIDC endpoints must be https (http is allowed only for localhost when ALLOW_MOCK_AUTH is enabled)"
        ],
        "userinfo rejection must reuse the fixed startup/doctor message"
    );
    let debug = format!("{userinfo_result:?}");
    assert!(
        !debug.contains(USERINFO_SECRET),
        "userinfo was echoed: {debug}"
    );
}

/// オプション値の実効値が from_env_with が組み立てる設定と一致する。
#[test]
fn test_validate_oidc_config_with_optional_values_match_from_env_with() {
    let mut env = oidc_required_env();
    env.insert("OIDC_COOKIE_SECURE".to_string(), "false".to_string());
    env.insert("OIDC_CLOCK_SKEW_SECS".to_string(), "120".to_string());
    env.insert("OIDC_MAX_AUTH_AGE_SECS".to_string(), "900".to_string());
    env.insert(
        "OIDC_REQUIRED_ACR".to_string(),
        " urn:acr:1, , urn:acr:2 ".to_string(),
    );
    env.insert("OIDC_REQUIRED_AMR".to_string(), " pwd, otp ".to_string());

    let result = crate::validate_oidc_config_with(result_lookup(&env, &[]));
    assert!(!result.cookie_secure);
    assert_eq!(result.clock_skew_secs, 120);
    assert_eq!(result.max_auth_age_secs, Some(900));
    assert_eq!(result.acr_amr_present, (true, true));
    assert!(result.hard_errors.is_empty());

    let state = crate::oidc::OidcState::from_env_with(result_lookup(&env, &[]))
        .expect("valid OIDC configuration")
        .expect("required variables are present");
    assert_eq!(state.config().cookie_secure, result.cookie_secure);
    assert_eq!(state.config().clock_skew_secs, result.clock_skew_secs);
    assert_eq!(
        *state.config().max_auth_age_secs.lock().unwrap(),
        result.max_auth_age_secs
    );
    assert_eq!(state.config().required_acr.lock().unwrap().len(), 2);
    assert_eq!(state.config().required_amr.lock().unwrap().len(), 2);

    // 範囲外の clock_skew は既定へフォールバックし、生値との差で doctor が警告する。
    let mut out_of_range = oidc_required_env();
    out_of_range.insert("OIDC_CLOCK_SKEW_SECS".to_string(), "301".to_string());
    let result = crate::validate_oidc_config_with(result_lookup(&out_of_range, &[]));
    assert_eq!(result.clock_skew_secs, crate::DEFAULT_CLOCK_SKEW_SECS);
    assert!(result.hard_errors.is_empty());
}
