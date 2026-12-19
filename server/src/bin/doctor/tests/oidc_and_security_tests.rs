use super::*;

// --- 2b. IPv4 loopback / 信頼済みプロキシ -------------------------------

#[test]
fn ipv4_localhost_truthy_values_add_a_warning() {
    // network.rs::ipv4_permitted と同じ真偽判定（大小文字無視）。
    // 値に依らず同じ警告文になることを固定し、値のエコーを防ぐ。
    const EXPECTED: &str =
        "ALLOW_IPV4_LOCALHOST is enabled; production should stay IPv6-only (SEC-01)";
    for value in ["1", "true", "TRUE", "TrUe"] {
        let results = check_all_with(lookup_from(&[("ALLOW_IPV4_LOCALHOST", value)]));
        let errors = errors_for(&results, "ipv4_localhost");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], EXPECTED, "value={value}");
    }
}

#[test]
fn ipv4_localhost_falsy_and_unset_add_no_warning() {
    for value in ["0", "false"] {
        let results = check_all_with(lookup_from(&[("ALLOW_IPV4_LOCALHOST", value)]));
        assert!(
            errors_for(&results, "ipv4_localhost").is_empty(),
            "value={value}"
        );
    }
    // 受理値外は IPv4 を許可しない（fail-closed）ため有効化警告は出さず、
    // 既定カテゴリに不正値警告のみを1件出す（値はエコーしない）。
    const INVALID: &str =
        "ALLOW_IPV4_LOCALHOST has an invalid boolean value; using false (fail-closed)";
    for value in ["no", ""] {
        let results = check_all_with(lookup_from(&[("ALLOW_IPV4_LOCALHOST", value)]));
        let errors = errors_for(&results, "ipv4_localhost");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], INVALID, "value={value}");
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "ipv4_localhost").is_empty());
}

#[test]
fn trusted_proxy_when_configured_warns_without_disclosing_value() {
    const CIDRS: &str = "203.0.113.7/32,198.51.100.0/24";
    let results = check_all_with(lookup_from(&[("TRUSTED_PROXY_CIDRS", CIDRS)]));
    let errors = errors_for(&results, "trusted_proxy");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert!(
        errors[0].contains("X-Forwarded-For") || errors[0].contains("XFF"),
        "XFF を信頼する旨の警告であるべき: {errors:?}"
    );
    for error in errors {
        assert!(!error.contains(CIDRS), "CIDR 値が漏洩: {error}");
        assert!(!error.contains("203.0.113.7"), "CIDR 値が漏洩: {error}");
        assert!(!error.contains("198.51.100.0"), "CIDR 値が漏洩: {error}");
    }
}

#[test]
fn trusted_proxy_unset_adds_no_warning() {
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "trusted_proxy").is_empty());
}

// --- 2c. OIDC clock skew ----------------------------------------------

#[test]
fn oidc_clock_skew_in_range_and_unset_add_no_warning() {
    for value in ["1", "60", "300"] {
        let results = check_all_with(lookup_from(&[("OIDC_CLOCK_SKEW_SECS", value)]));
        assert!(
            errors_for(&results, "oidc_clock_skew").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "oidc_clock_skew").is_empty());
}

#[test]
fn oidc_clock_skew_out_of_range_warns_without_disclosing_value() {
    const EXPECTED: &str = "OIDC_CLOCK_SKEW_SECS is outside 1..=300; using default 60 seconds";
    const LEAKY: &str = "999999999";
    for value in ["0", "301", "-1", "abc", LEAKY] {
        let results = check_all_with(lookup_from(&[("OIDC_CLOCK_SKEW_SECS", value)]));
        let errors = errors_for(&results, "oidc_clock_skew");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        // 固定文言なので設定値は一切含まれない（値のエコーなし）。
        assert_eq!(errors[0], EXPECTED, "value={value}");
        assert!(!errors[0].contains(LEAKY), "設定値が漏洩");
    }
}

// --- 2d. タイムアウト / 試行回数のフォールバック検出 --------------------

#[test]
fn ipfs_timeout_fallback_is_warned_without_disclosing_value() {
    const EXPECTED: &str = "IPFS_TIMEOUT_SECS is invalid or outside 1..=300; using default";
    const LEAKY: &str = "999999999";
    for value in ["abc", "0", "301", LEAKY] {
        let results = check_all_with(lookup_from(&[("IPFS_TIMEOUT_SECS", value)]));
        let errors = errors_for(&results, "ipfs_timeout");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        // 固定文言なので設定値は一切含まれない（値のエコーなし）。
        assert_eq!(errors[0], EXPECTED, "value={value}");
        assert!(!errors[0].contains(LEAKY), "設定値が漏洩");
    }
    for value in ["1", "15", "300"] {
        let results = check_all_with(lookup_from(&[("IPFS_TIMEOUT_SECS", value)]));
        assert!(
            errors_for(&results, "ipfs_timeout").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "ipfs_timeout").is_empty());
}

#[test]
fn ipfs_max_attempts_fallback_is_warned_without_disclosing_value() {
    const EXPECTED: &str = "IPFS_MAX_ATTEMPTS is invalid or outside 1..=5; using default";
    const LEAKY: &str = "999999999";
    for value in ["abc", "0", "6", LEAKY] {
        let results = check_all_with(lookup_from(&[("IPFS_MAX_ATTEMPTS", value)]));
        let errors = errors_for(&results, "ipfs_max_attempts");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], EXPECTED, "value={value}");
        assert!(!errors[0].contains(LEAKY), "設定値が漏洩");
    }
    for value in ["1", "3", "5"] {
        let results = check_all_with(lookup_from(&[("IPFS_MAX_ATTEMPTS", value)]));
        assert!(
            errors_for(&results, "ipfs_max_attempts").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "ipfs_max_attempts").is_empty());
}

#[test]
fn oidc_http_timeout_fallback_is_warned_without_disclosing_value() {
    const EXPECTED: &str = "OIDC_HTTP_TIMEOUT_SECS is invalid or outside 1..=60; using default";
    const LEAKY: &str = "999999999";
    for value in ["abc", "0", "61", LEAKY] {
        let results = check_all_with(lookup_from(&[("OIDC_HTTP_TIMEOUT_SECS", value)]));
        let errors = errors_for(&results, "oidc_http_timeout");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], EXPECTED, "value={value}");
        assert!(!errors[0].contains(LEAKY), "設定値が漏洩");
    }
    for value in ["1", "10", "60"] {
        let results = check_all_with(lookup_from(&[("OIDC_HTTP_TIMEOUT_SECS", value)]));
        assert!(
            errors_for(&results, "oidc_http_timeout").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "oidc_http_timeout").is_empty());
}

#[test]
fn graceful_drain_timeout_fallback_is_warned_without_disclosing_value() {
    const EXPECTED: &str =
        "GRACEFUL_DRAIN_TIMEOUT_SECS is invalid or outside 1..=300; using default";
    const LEAKY: &str = "999999999";
    for value in ["abc", "0", "301", LEAKY] {
        let results = check_all_with(lookup_from(&[("GRACEFUL_DRAIN_TIMEOUT_SECS", value)]));
        let errors = errors_for(&results, "graceful_drain_timeout");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        // 固定文言なので設定値は一切含まれない（値のエコーなし）。
        assert_eq!(errors[0], EXPECTED, "value={value}");
        assert!(!errors[0].contains(LEAKY), "設定値が漏洩");
    }
    for value in ["1", "30", "300"] {
        let results = check_all_with(lookup_from(&[("GRACEFUL_DRAIN_TIMEOUT_SECS", value)]));
        assert!(
            errors_for(&results, "graceful_drain_timeout").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "graceful_drain_timeout").is_empty());
}

#[test]
fn moderation_finalize_interval_fallback_is_warned_without_disclosing_value() {
    const EXPECTED: &str =
        "MODERATION_FINALIZE_INTERVAL_SECS is invalid or outside 30..=3600; using default";
    const LEAKY: &str = "999999999";
    for value in ["abc", "0", "29", "3601", LEAKY] {
        let results = check_all_with(lookup_from(&[("MODERATION_FINALIZE_INTERVAL_SECS", value)]));
        let errors = errors_for(&results, "moderation_finalize_interval");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        // 固定文言なので設定値は一切含まれない（値のエコーなし）。
        assert_eq!(errors[0], EXPECTED, "value={value}");
        assert!(!errors[0].contains(LEAKY), "設定値が漏洩");
    }
    for value in ["30", "300", "3600"] {
        let results = check_all_with(lookup_from(&[("MODERATION_FINALIZE_INTERVAL_SECS", value)]));
        assert!(
            errors_for(&results, "moderation_finalize_interval").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "moderation_finalize_interval").is_empty());
}

// --- 2e. 追加の設定診断（R2 監査対応） --------------------------------

#[test]
fn oidc_max_auth_age_invalid_warns_without_disclosing_value() {
    const GREATER: &str = "OIDC_MAX_AUTH_AGE_SECS must be greater than 0";
    const POSITIVE: &str = "OIDC_MAX_AUTH_AGE_SECS must be a positive integer";
    const TOO_LARGE: &str = "OIDC_MAX_AUTH_AGE_SECS must not exceed 2592000 seconds (30 days)";
    for (value, expected) in [
        ("0", GREATER),
        ("-1", POSITIVE),
        ("abc", POSITIVE),
        ("18446744073709551615", TOO_LARGE), // 上限超過
        ("999999999999999999999999999999", POSITIVE),
    ] {
        let results = check_all_with(lookup_from(&[("OIDC_MAX_AUTH_AGE_SECS", value)]));
        let errors = errors_for(&results, "oidc_max_auth_age");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        // 固定文言なので設定値は一切含まれない（値のエコーなし）。
        assert_eq!(errors[0], expected, "value={value}");
    }
    for value in ["1", "60", "3600"] {
        let results = check_all_with(lookup_from(&[("OIDC_MAX_AUTH_AGE_SECS", value)]));
        assert!(
            errors_for(&results, "oidc_max_auth_age").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "oidc_max_auth_age").is_empty());
    // mock 有効かつ 7 変数未揃いなら from_env_with は Ok(None) を返すため警告しない。
    let results = check_all_with(lookup_from(&[
        ("ALLOW_MOCK_AUTH", "1"),
        ("OIDC_MAX_AUTH_AGE_SECS", "0"),
    ]));
    assert!(errors_for(&results, "oidc_max_auth_age").is_empty());
}

#[test]
fn oidc_max_auth_age_mock_with_complete_oidc_warns_without_disclosing_value() {
    // mock 有効でも OIDC 7 変数が揃っていれば from_env_with は max_auth_age を
    // 検証して Err を返すため、doctor も警告する（値はエコーしない）。
    const GREATER: &str = "OIDC_MAX_AUTH_AGE_SECS must be greater than 0";
    const POSITIVE: &str = "OIDC_MAX_AUTH_AGE_SECS must be a positive integer";
    for (value, expected) in [("0", GREATER), ("-1", POSITIVE), ("abc", POSITIVE)] {
        let mut pairs = oidc_complete_pairs("https://issuer.example.jp");
        pairs.push(("ALLOW_MOCK_AUTH", "1"));
        pairs.push(("OIDC_MAX_AUTH_AGE_SECS", value));
        let results = check_all_with(lookup_from(&pairs));
        let errors = errors_for(&results, "oidc_max_auth_age");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], expected, "value={value}");
    }
    // 有効値なら mock 有効・7 変数揃いでも警告しない。
    let mut pairs = oidc_complete_pairs("https://issuer.example.jp");
    pairs.push(("ALLOW_MOCK_AUTH", "1"));
    pairs.push(("OIDC_MAX_AUTH_AGE_SECS", "900"));
    let results = check_all_with(lookup_from(&pairs));
    assert!(errors_for(&results, "oidc_max_auth_age").is_empty());
}

#[test]
fn oidc_max_auth_age_mock_with_incomplete_oidc_adds_no_warning() {
    // 7 変数が揃っていなければ from_env_with は Ok(None) を返し max_auth_age を
    // 解析しないため、mock 有効時は警告しない。
    let scenarios: [&str; 2] = ["OIDC_JWKS_URI", "OIDC_CLIENT_SECRET"];
    for missing in scenarios {
        let mut pairs = oidc_complete_pairs("https://issuer.example.jp");
        pairs.retain(|(key, _)| *key != missing);
        pairs.push(("ALLOW_MOCK_AUTH", "1"));
        pairs.push(("OIDC_MAX_AUTH_AGE_SECS", "0"));
        let results = check_all_with(lookup_from(&pairs));
        assert!(
            errors_for(&results, "oidc_max_auth_age").is_empty(),
            "missing={missing}"
        );
    }
}

#[test]
fn production_warns_when_required_oidc_value_is_empty_without_disclosing_value() {
    // OIDC 必須値が Some でも trim 後空文字なら「未設定」と同じく警告する。
    // 警告文は固定で、設定値（秘密情報を含む）を一切エコーしない。
    const EXPECTED: &str = "OIDC is not configured (OIDC_* environment variables are required)";
    for key in ["OIDC_CLIENT_ID", "OIDC_CLIENT_SECRET"] {
        for raw in ["", "   ", "\t\n"] {
            let mut pairs = oidc_complete_pairs("https://issuer.example.jp");
            pairs.retain(|(name, _)| *name != key);
            pairs.push((key, raw));
            // PINATA_JWT とバックアップ必須設定を揃え、production の警告を
            // OIDC 未設定だけに孤立させる（新規バックアップ警告の混入を防ぐ）。
            pairs.push(("PINATA_JWT", "real-production-jwt"));
            pairs.push(("BACKUP_GPG_RECIPIENT", "backup@example.jp"));
            // DB 必須化の警告を混入させないため絶対パスを明示（値はエコーしない）。
            pairs.push(("DATABASE_URL", "file:/var/lib/openillustration/local.db"));
            let results = check_all_with(lookup_from(&pairs));
            let errors = errors_for(&results, "production");
            assert_eq!(errors.len(), 1, "key={key}, raw={raw:?}, errors={errors:?}");
            // 固定文言なので空文字・空白の設定値は一切含まれない（値のエコーなし）。
            assert_eq!(errors[0], EXPECTED, "key={key}, raw={raw:?}");

            // 同じ空値ハードエラーは oidc_endpoint_urls にも固定文言で流れる。
            // 起動拒否なのに --strict が exit 0 になる fail-open を防ぐ。
            const EMPTY_WARNING: &str = "OIDC configuration values must not be empty";
            let oidc_errors = errors_for(&results, "oidc_endpoint_urls");
            assert_eq!(
                oidc_errors.len(),
                1,
                "key={key}, raw={raw:?}, oidc_errors={oidc_errors:?}"
            );
            assert_eq!(oidc_errors[0], EMPTY_WARNING, "key={key}, raw={raw:?}");
            // 生値（空文字・空白・設定値）や 0xff は一切エコーしない。
            for error in oidc_errors {
                assert!(!error.is_empty(), "空の警告文: key={key}, raw={raw:?}");
                assert!(
                    !error.as_bytes().contains(&0xff),
                    "0xff が漏洩: key={key}, raw={raw:?}, error={error}"
                );
                for (_, configured) in &pairs {
                    if !configured.is_empty() {
                        assert!(
                            !error.contains(*configured),
                            "設定値が漏洩: key={key}, raw={raw:?}, configured={configured:?}, error={error}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn expose_internal_errors_truthy_warns_without_disclosing_value() {
    const EXPECTED: &str =
        "EXPOSE_INTERNAL_ERRORS is enabled; internal error details are exposed to clients";
    for value in ["1", "true", "TRUE", "TrUe"] {
        let results = check_all_with(lookup_from(&[("EXPOSE_INTERNAL_ERRORS", value)]));
        let errors = errors_for(&results, "expose_internal_errors");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], EXPECTED, "value={value}");
    }
    for value in ["0", "false"] {
        let results = check_all_with(lookup_from(&[("EXPOSE_INTERNAL_ERRORS", value)]));
        assert!(
            errors_for(&results, "expose_internal_errors").is_empty(),
            "value={value}"
        );
    }
    // 受理値外は内部詳細を公開せず（fail-closed）、不正値警告のみを1件出す。
    const INVALID: &str =
        "EXPOSE_INTERNAL_ERRORS has an invalid boolean value; using false (fail-closed)";
    for value in ["no", ""] {
        let results = check_all_with(lookup_from(&[("EXPOSE_INTERNAL_ERRORS", value)]));
        let errors = errors_for(&results, "expose_internal_errors");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], INVALID, "value={value}");
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "expose_internal_errors").is_empty());
    // mock 有効時（開発環境）は警告しない。
    let results = check_all_with(lookup_from(&[
        ("ALLOW_MOCK_AUTH", "1"),
        ("EXPOSE_INTERNAL_ERRORS", "1"),
    ]));
    assert!(errors_for(&results, "expose_internal_errors").is_empty());
}

#[test]
fn allowed_origins_missing_or_empty_warns_without_disclosing_value() {
    const EXPECTED: &str = "ALLOWED_ORIGINS has no valid http(s) origin (unset, empty, or all entries invalid) while mock auth is disabled; all CORS origins are rejected";
    let scenarios: [&[(&str, &str)]; 3] = [
        &[],
        &[("ALLOWED_ORIGINS", "")],
        &[("ALLOWED_ORIGINS", " , , ")],
    ];
    for pairs in scenarios {
        let results = check_all_with(lookup_from(pairs));
        let errors = errors_for(&results, "allowed_origins");
        assert_eq!(errors.len(), 1, "pairs={pairs:?}, errors={errors:?}");
        assert_eq!(errors[0], EXPECTED, "pairs={pairs:?}");
    }
    // オリジン値は出力しない。
    const ORIGIN: &str = "https://allowed-origin.example";
    let results = check_all_with(lookup_from(&[("ALLOWED_ORIGINS", ORIGIN)]));
    let errors = errors_for(&results, "allowed_origins");
    assert!(errors.is_empty(), "errors={errors:?}");
    for error in errors {
        assert!(!error.contains(ORIGIN), "オリジン値が漏洩: {error}");
    }
    // mock 有効時は未設定でも警告しない（開発用既定オリジンが使われる）。
    let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", "1")]));
    assert!(errors_for(&results, "allowed_origins").is_empty());
}

#[test]
fn allowed_origins_uses_real_parser_result_without_disclosing_value() {
    const EXPECTED: &str = "ALLOWED_ORIGINS has no valid http(s) origin (unset, empty, or all entries invalid) while mock auth is disabled; all CORS origins are rejected";

    // http(s) scheme のない不正要素は実パーサで全て捨てられ、空ベクタ→警告。
    // 旧「非空」判定では見逃していたケース。値はエコーしない。
    const INVALID: &str = "example.com,foo";
    let results = check_all_with(lookup_from(&[("ALLOWED_ORIGINS", INVALID)]));
    let errors = errors_for(&results, "allowed_origins");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(errors[0], EXPECTED);
    assert!(!errors[0].contains(INVALID), "オリジン値が漏洩: {errors:?}");

    // 本番相当は https のみ。http は起動ゲートと同じ共有判定で拒否され、
    // 固定文言警告になる（設定値はエコーしない）。
    const HTTP_ORIGIN: &str = "http://api.example.org";
    let results = check_all_with(lookup_from(&[("ALLOWED_ORIGINS", HTTP_ORIGIN)]));
    let errors = errors_for(&results, "allowed_origins");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(errors[0], EXPECTED);
    assert!(
        !errors[0].contains(HTTP_ORIGIN),
        "オリジン値が漏洩: {errors:?}"
    );

    // 有効なオリジン（複数指定）は警告なし。null opaque origin は受け付けない。
    let value = "https://a.example,https://b.example";
    let results = check_all_with(lookup_from(&[("ALLOWED_ORIGINS", value)]));
    assert!(
        errors_for(&results, "allowed_origins").is_empty(),
        "value={value}"
    );
    let results = check_all_with(lookup_from(&[("ALLOWED_ORIGINS", "null")]));
    assert_eq!(
        errors_for(&results, "allowed_origins").len(),
        1,
        "null origin must be rejected"
    );

    // 未設定（mock 偽）は警告、mock 有効時は警告なし（既存挙動を維持）。
    let results = check_all_with(lookup_from(&[]));
    assert_eq!(errors_for(&results, "allowed_origins").len(), 1);
    let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", "1")]));
    assert!(errors_for(&results, "allowed_origins").is_empty());
}

#[test]
fn oidc_cookie_secure_falsy_warns_without_disclosing_value() {
    const EXPECTED: &str = "OIDC_COOKIE_SECURE is disabled; refresh and OIDC state cookies will lack the Secure attribute";
    for value in ["0", "false", "FALSE", "FaLsE"] {
        let results = check_all_with(lookup_from(&[("OIDC_COOKIE_SECURE", value)]));
        let errors = errors_for(&results, "oidc_cookie_secure");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], EXPECTED, "value={value}");
    }
    for value in ["1", "true"] {
        let results = check_all_with(lookup_from(&[("OIDC_COOKIE_SECURE", value)]));
        assert!(
            errors_for(&results, "oidc_cookie_secure").is_empty(),
            "value={value}"
        );
    }
    // 受理値外（yes / 空）は Secure を外さない（fail-closed）ため無効化警告は出さず、
    // 不正値警告のみを1件出す（値はエコーしない）。
    const INVALID: &str =
        "OIDC_COOKIE_SECURE has an invalid boolean value; using true (fail-closed)";
    for value in ["yes", ""] {
        let results = check_all_with(lookup_from(&[("OIDC_COOKIE_SECURE", value)]));
        let errors = errors_for(&results, "oidc_cookie_secure");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], INVALID, "value={value}");
    }
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "oidc_cookie_secure").is_empty());
    // mock 有効時は警告しない。
    let results = check_all_with(lookup_from(&[
        ("ALLOW_MOCK_AUTH", "1"),
        ("OIDC_COOKIE_SECURE", "0"),
    ]));
    assert!(errors_for(&results, "oidc_cookie_secure").is_empty());
}

#[test]
fn oidc_required_assurance_unset_warns_without_disclosing_value() {
    const ACR: &str =
        "OIDC_REQUIRED_ACR is not set; no required authentication context class is enforced";
    const AMR: &str = "OIDC_REQUIRED_AMR is not set; no required authentication method is enforced";

    let results = check_all_with(lookup_from(&[]));
    let errors = errors_for(&results, "oidc_required_assurance");
    assert_eq!(errors.len(), 2, "errors={errors:?}");
    assert_eq!(errors[0], ACR);
    assert_eq!(errors[1], AMR);

    // 空要素のみでも未設定と同じく警告する。
    let results = check_all_with(lookup_from(&[
        ("OIDC_REQUIRED_ACR", " , "),
        ("OIDC_REQUIRED_AMR", "   "),
    ]));
    assert_eq!(errors_for(&results, "oidc_required_assurance").len(), 2);

    // 両方設定されていれば警告しない。
    let results = check_all_with(lookup_from(&[
        ("OIDC_REQUIRED_ACR", "urn:example:acr"),
        ("OIDC_REQUIRED_AMR", "pwd,mfa"),
    ]));
    assert!(errors_for(&results, "oidc_required_assurance").is_empty());

    // 片方だけ設定なら未設定側のみ警告し、設定値は出力しない。
    let results = check_all_with(lookup_from(&[("OIDC_REQUIRED_ACR", "urn:example:acr")]));
    let errors = errors_for(&results, "oidc_required_assurance");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(errors[0], AMR);
    assert!(
        !errors[0].contains("urn:example:acr"),
        "設定値が漏洩: {}",
        errors[0]
    );

    // mock 有効時は警告しない。
    let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", "1")]));
    assert!(errors_for(&results, "oidc_required_assurance").is_empty());
}

// --- 2f. OIDC エンドポイント URL ---------------------------------------

const OIDC_ENDPOINT_URL_KEYS: [&str; 5] = [
    "OIDC_ISSUER",
    "OIDC_REDIRECT_URI",
    "OIDC_AUTHORIZATION_ENDPOINT",
    "OIDC_TOKEN_ENDPOINT",
    "OIDC_JWKS_URI",
];
const OIDC_ENDPOINT_URL_WARNING: &str = "OIDC endpoints must be https (http is allowed only for localhost when ALLOW_MOCK_AUTH is enabled)";

/// OIDC 7 変数をすべて揃えた環境を組み立てる（5 エンドポイントは同じ URL）。
pub(super) fn oidc_complete_pairs<'a>(endpoint: &'a str) -> Vec<(&'static str, &'a str)> {
    let mut pairs: Vec<(&'static str, &'a str)> = vec![
        ("OIDC_CLIENT_ID", "client-id"),
        ("OIDC_CLIENT_SECRET", "client-secret"),
    ];
    pairs.extend(OIDC_ENDPOINT_URL_KEYS.iter().map(|key| (*key, endpoint)));
    pairs
}

#[test]
fn oidc_endpoint_urls_https_adds_no_warning() {
    let pairs = oidc_complete_pairs("https://issuer.example.jp/.well-known/openid-configuration");
    let results = check_all_with(lookup_from(&pairs));
    assert!(
        errors_for(&results, "oidc_endpoint_urls").is_empty(),
        "errors={:?}",
        errors_for(&results, "oidc_endpoint_urls")
    );

    // 7 変数が揃っていなければ（例: OIDC_JWKS_URI 欠落）検証しない。
    let mut incomplete = oidc_complete_pairs("http://remote.example.jp/issuer");
    incomplete.retain(|(key, _)| *key != "OIDC_JWKS_URI");
    let results = check_all_with(lookup_from(&incomplete));
    assert!(errors_for(&results, "oidc_endpoint_urls").is_empty());
}

#[test]
fn oidc_endpoint_urls_http_in_production_warns_without_disclosing_value() {
    const LEAKY: &str = "http://remote-secret.example.jp/path";
    let pairs = oidc_complete_pairs(LEAKY);
    let results = check_all_with(lookup_from(&pairs));
    let errors = errors_for(&results, "oidc_endpoint_urls");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(errors[0], OIDC_ENDPOINT_URL_WARNING);
    assert!(!errors[0].contains(LEAKY), "設定値が漏洩: {}", errors[0]);
}

#[test]
fn oidc_endpoint_urls_mock_allows_only_localhost_http() {
    // mock 有効時は localhost 系の http のみ警告なし。
    for host in ["localhost", "127.0.0.1", "[::1]", "::1"] {
        let url = if host == "::1" {
            "http://[::1]/endpoint".to_string()
        } else {
            format!("http://{host}/endpoint")
        };
        let mut pairs = oidc_complete_pairs(&url);
        pairs.push(("ALLOW_MOCK_AUTH", "1"));
        let results = check_all_with(lookup_from(&pairs));
        let errors = errors_for(&results, "oidc_endpoint_urls");
        assert!(errors.is_empty(), "host={host}, errors={errors:?}");
    }

    // mock 有効でもリモートの http は警告する（from_env_with と同じ条件）。
    const LEAKY: &str = "http://remote-secret.example.jp/issuer";
    let mut pairs = oidc_complete_pairs("https://issuer.example.jp");
    pairs.retain(|(key, _)| *key != "OIDC_ISSUER");
    pairs.push(("OIDC_ISSUER", LEAKY));
    pairs.push(("ALLOW_MOCK_AUTH", "1"));
    let results = check_all_with(lookup_from(&pairs));
    let errors = errors_for(&results, "oidc_endpoint_urls");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(errors[0], OIDC_ENDPOINT_URL_WARNING);
    assert!(!errors[0].contains(LEAKY), "設定値が漏洩: {}", errors[0]);
}
