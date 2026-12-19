use super::*;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;

// --- 1. 引数パース -----------------------------------------------------

#[test]
fn parse_no_arguments_runs_non_strict() {
    assert_eq!(
        parse_args_from(argv(&[])),
        ParseOutcome::Run { strict: false }
    );
}

#[test]
fn parse_strict_flag_runs_strict() {
    assert_eq!(
        parse_args_from(argv(&["--strict"])),
        ParseOutcome::Run { strict: true }
    );
}

#[test]
fn parse_help_flags_request_help() {
    assert_eq!(parse_args_from(argv(&["--help"])), ParseOutcome::Help);
    assert_eq!(parse_args_from(argv(&["-h"])), ParseOutcome::Help);
}

#[test]
fn parse_unknown_argument_is_reported() {
    assert_eq!(
        parse_args_from(argv(&["--bogus"])),
        ParseOutcome::UnknownArgument("--bogus".to_string())
    );
}

#[test]
fn parse_multiple_arguments_is_rejected() {
    // ヘルプを含む併用は Help となるため、ここではヘルプ無しの多引数を検証する。
    assert_eq!(
        parse_args_from(argv(&["--strict", "--unknown"])),
        ParseOutcome::TooManyArguments
    );
    assert_eq!(
        parse_args_from(argv(&["--strict", "--strict"])),
        ParseOutcome::TooManyArguments
    );
}

#[test]
fn parse_strict_with_help_requests_help() {
    // 他 CLI と整合: --strict と --help の併用はエラーではなくヘルプ表示。
    assert_eq!(
        parse_args_from(argv(&["--strict", "--help"])),
        ParseOutcome::Help
    );
    assert_eq!(
        parse_args_from(argv(&["--strict", "-h"])),
        ParseOutcome::Help
    );
}

#[test]
fn parse_help_with_strict_requests_help() {
    // 順序を逆にしてもヘルプが優先される（引数3つ以上も同様）。
    assert_eq!(
        parse_args_from(argv(&["--help", "--strict"])),
        ParseOutcome::Help
    );
    assert_eq!(
        parse_args_from(argv(&["-h", "--strict"])),
        ParseOutcome::Help
    );
    assert_eq!(
        parse_args_from(argv(&["--strict", "--bogus", "--help"])),
        ParseOutcome::Help
    );
}

#[test]
fn parse_only_the_exact_strict_flag_enables_strict() {
    // 完全一致以外は true にならず、不明引数として扱われる。
    for arg in ["--STRICT", "strict", "--strict=true", "-s"] {
        assert_eq!(
            parse_args_from(argv(&[arg])),
            ParseOutcome::UnknownArgument(arg.to_string()),
            "unexpected outcome for {arg}"
        );
    }
}

// --- 2. 設定判定（依存注入） ------------------------------------------

#[test]
fn check_always_reports_twenty_three_categories() {
    // CLI が表示する "N check(s)" を固定する（既存挙動の回帰防止）。
    // 5 カテゴリ追加（oidc_max_auth_age / oidc_cookie_secure /
    // oidc_required_assurance / expose_internal_errors / allowed_origins）で
    // 14 -> 19。さらにフォールバック検出の2カテゴリ追加
    // （graceful_drain_timeout / moderation_finalize_interval）で 19 -> 21。
    // OIDC エンドポイント URL 検証（oidc_endpoint_urls）の追加で 21 -> 22。
    // AUDIT_EXPECT_ROOT 診断（audit_expect_root）の追加で 22 -> 23。
    // シナリオに依存せず常に同じカテゴリ数になることを保証する。
    let scenarios: [&[(&str, &str)]; 4] = [
        &[],
        &[("ALLOW_MOCK_AUTH", "1")],
        &[
            ("ALLOW_MOCK_AUTH", "1"),
            ("OIDC_ISSUER", "https://issuer.example"),
        ],
        &[
            ("ALLOW_IPV4_LOCALHOST", "1"),
            ("TRUSTED_PROXY_CIDRS", "203.0.113.7/32"),
        ],
    ];
    for pairs in scenarios {
        assert_eq!(
            check_all_with(lookup_from(pairs)).len(),
            23,
            "pairs={pairs:?}"
        );
    }
}

#[test]
fn log_format_invalid_warns_without_disclosing_value() {
    // 未設定と json / text（大小文字不問）は受理し、LOG_FORMAT の警告を出さない。
    for pairs in [
        vec![],
        vec![("LOG_FORMAT", "json")],
        vec![("LOG_FORMAT", "JSON")],
        vec![("LOG_FORMAT", "text")],
        vec![("LOG_FORMAT", "TeXt")],
    ] {
        let results = check_all_with(lookup_from(&pairs));
        assert!(
            !errors_for(&results, "production")
                .iter()
                .any(|error| error.as_str() == server::LOG_FORMAT_INVALID_WARNING),
            "pairs={pairs:?}"
        );
    }

    // タイポ等は固定文言警告へ倒す（設定値・生バイトはエコーしない）。
    for value in ["jsonn", "xml", " JSON "] {
        let results = check_all_with(lookup_from(&[("LOG_FORMAT", value)]));
        let errors = errors_for(&results, "production");
        assert!(
            errors
                .iter()
                .any(|error| error.as_str() == server::LOG_FORMAT_INVALID_WARNING),
            "value={value:?}, errors={errors:?}"
        );
        for error in errors {
            assert!(!error.contains(value.trim()), "設定値が漏洩: {error}");
        }
    }

    // 非 UTF-8 は生バイト保持せず同じ固定文言へマージする（check23 不変）。
    let results = check_all_with(|name: &str| {
        if name == "LOG_FORMAT" {
            Err(std::env::VarError::NotUnicode(
                std::ffi::OsString::from_vec(vec![0xff]),
            ))
        } else {
            Err(std::env::VarError::NotPresent)
        }
    });
    let errors = errors_for(&results, "production");
    assert!(
        errors
            .iter()
            .any(|error| error.as_str() == server::LOG_FORMAT_INVALID_WARNING),
        "errors={errors:?}"
    );
    for error in errors {
        assert!(
            !error.contains('\u{fffd}') && !error.as_bytes().contains(&0xff),
            "生バイトが漏洩: {error}"
        );
    }
}

#[test]
fn mock_auth_alone_adds_a_warning() {
    let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", "1")]));
    let errors = errors_for(&results, "mock_auth_enabled");
    assert_eq!(errors.len(), 1, "mock 単独でも問題を計上すべき: {errors:?}");
    assert!(
        errors[0].contains("ALLOW_MOCK_AUTH is enabled"),
        "警告文に設定名を含める（秘密値は出力しない）: {errors:?}"
    );
    assert!(
        errors_for(&results, "mock_auth_with_production_config").is_empty(),
        "本番設定が無い場合は併用警告を出さない"
    );
    assert!(
        errors_for(&results, "production").is_empty(),
        "allow_mock_auth が真なら production_config_errors は空"
    );
}

#[test]
fn mock_auth_truthy_values_are_recognized_and_falsy_are_not() {
    for value in ["1", "true", "TRUE", "TrUe"] {
        let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", value)]));
        assert_eq!(
            errors_for(&results, "mock_auth_enabled").len(),
            1,
            "value={value}"
        );
    }
    for value in ["0", "false"] {
        let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", value)]));
        assert!(
            errors_for(&results, "mock_auth_enabled").is_empty(),
            "value={value}"
        );
    }
    // 受理値外（no / 空）は有効化せず、fail-closed の固定警告を1件だけ出す。
    // 警告文は設定名と安全側既定値のみで、不正値はエコーしない。
    const INVALID: &str = "ALLOW_MOCK_AUTH has an invalid boolean value; using false (fail-closed)";
    for value in ["no", ""] {
        let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", value)]));
        let errors = errors_for(&results, "mock_auth_enabled");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], INVALID, "value={value}");
    }
}

#[test]
fn unset_mock_auth_is_disabled() {
    let results = check_all_with(lookup_from(&[]));
    assert!(errors_for(&results, "mock_auth_enabled").is_empty());
    assert!(errors_for(&results, "mock_auth_with_production_config").is_empty());
}

#[test]
fn mock_auth_combined_with_production_config_is_reported() {
    let scenarios: [&[(&str, &str)]; 3] = [
        &[
            ("ALLOW_MOCK_AUTH", "1"),
            ("OIDC_ISSUER", "https://issuer.example"),
        ],
        &[
            ("ALLOW_MOCK_AUTH", "1"),
            ("PINATA_JWT", "real-production-jwt"),
        ],
        &[
            ("ALLOW_MOCK_AUTH", "1"),
            ("JWT_RSA_PRIVATE_KEY_PEM", "-----BEGIN PRIVATE KEY-----"),
        ],
    ];
    for pairs in scenarios {
        let results = check_all_with(lookup_from(pairs));
        let errors = errors_for(&results, "mock_auth_with_production_config");
        assert_eq!(errors.len(), 1, "pairs={pairs:?}");
        assert!(errors[0].contains("do not deploy"), "{errors:?}");
    }
}

#[test]
fn mock_auth_with_mock_pinata_value_is_not_a_combination() {
    for pinata in ["mock_jwt", " mock_jwt ", "\tmock_jwt", "", " ", "\t"] {
        let results = check_all_with(lookup_from(&[
            ("ALLOW_MOCK_AUTH", "1"),
            ("PINATA_JWT", pinata),
        ]));
        assert!(
            errors_for(&results, "mock_auth_with_production_config").is_empty(),
            "pinata={pinata}"
        );
    }
}

#[test]
fn invalid_ipfs_gateway_entries_increase_problem_count() {
    let results = check_all_with(lookup_from(&[(
        "IPFS_GATEWAYS",
        "not-a-url, ftp://foo/{cid}, https://ok.example/ipfs/{cid}",
    )]));
    let errors = errors_for(&results, "ipfs_gateways");
    assert_eq!(
        errors.len(),
        1,
        "expected invalid-entry warning: {errors:?}"
    );
    assert!(
        errors[0].contains("2 invalid entry(ies)"),
        "不正な 2 件が件数に反映されるべき: {errors:?}"
    );
}

#[test]
fn all_invalid_ipfs_gateways_report_both_warnings() {
    let results = check_all_with(lookup_from(&[("IPFS_GATEWAYS", "nope, ftp://x/{cid}")]));
    let errors = errors_for(&results, "ipfs_gateways");
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("2 invalid entry(ies)"))
    );
    assert!(
        errors
            .iter()
            .any(|error| error.contains("no valid IPFS gateway"))
    );
}

#[test]
fn unset_ipfs_gateways_uses_default_without_warning() {
    let results = check_all_with(lookup_from(&[]));
    assert!(
        errors_for(&results, "ipfs_gateways").is_empty(),
        "未設定時は既定ゲートウェイを使うため加算しない"
    );
}

#[test]
fn valid_ipfs_gateways_add_no_invalid_entry_warning() {
    let results = check_all_with(lookup_from(&[(
        "IPFS_GATEWAYS",
        "https://a.example/ipfs/{cid},https://b.example/ipfs/{cid}",
    )]));
    assert!(errors_for(&results, "ipfs_gateways").is_empty());
}

#[test]
fn secret_values_are_never_printed_in_problems() {
    const JWT: &str = "jwt-super-secret-value-1234567890-abcdef";
    const PINATA: &str = "pinata-super-secret-1234567890-abcdef";
    const OIDC: &str = "oidc-super-secret-1234567890-abcdef";
    let results = check_all_with(lookup_from(&[
        ("JWT_SECRET", JWT),
        ("PINATA_JWT", PINATA),
        ("OIDC_CLIENT_SECRET", OIDC),
        ("ALLOW_MOCK_AUTH", "1"),
    ]));
    for (_, errors) in &results {
        for error in errors {
            assert!(!error.contains(JWT), "JWT_SECRET が漏洩: {error}");
            assert!(!error.contains(PINATA), "PINATA_JWT が漏洩: {error}");
            assert!(!error.contains(OIDC), "OIDC_CLIENT_SECRET が漏洩: {error}");
        }
    }

    // 非 UTF-8 の必須値は生バイトを一切警告へ出さず、固定文言だけを出す。
    let pairs: [(&str, &str); 2] = [("OIDC_CLIENT_SECRET", OIDC), ("ALLOW_MOCK_AUTH", "1")];
    let base = lookup_from(&pairs);
    let results = check_all_with(|name: &str| {
        if name == "OIDC_ISSUER" {
            Err(std::env::VarError::NotUnicode(
                std::ffi::OsString::from_vec(vec![0xff]),
            ))
        } else {
            base(name)
        }
    });
    let errors = errors_for(&results, "oidc_endpoint_urls");
    assert_eq!(
        errors.len(),
        1,
        "非 UTF-8 は固定文言の警告になる: {errors:?}"
    );
    assert_eq!(
        errors[0], "OIDC configuration values must be valid UTF-8",
        "非 UTF-8 は固定文言の警告になる: {errors:?}"
    );
    for (_, errors) in &results {
        for error in errors {
            assert!(!error.contains('\u{fffd}'), "非 UTF-8 が漏洩: {error}");
            assert!(
                !error.as_bytes().contains(&0xff),
                "非 UTF-8 バイトが漏洩: {error}"
            );
            assert!(!error.contains(OIDC), "OIDC_CLIENT_SECRET が漏洩: {error}");
        }
    }

    // DATABASE_TOKEN と MODERATION_OPERATOR_HASHES の非 UTF-8 も run() と同じ
    // 固定文言で production カテゴリへ警告化する（新規テスト関数なし・53件維持）。
    // 生バイトは一切エコーせず、値の有無だけを診断する。
    for (name, expected) in [
        (
            "DATABASE_TOKEN",
            "DATABASE_TOKEN must be a valid UTF-8 string",
        ),
        (
            "MODERATION_OPERATOR_HASHES",
            MODERATION_OPERATORS_NON_UTF8_WARNING,
        ),
    ] {
        let results = check_all_with(|key: &str| {
            if key == name {
                Err(std::env::VarError::NotUnicode(
                    std::ffi::OsString::from_vec(vec![0xff]),
                ))
            } else {
                Err(std::env::VarError::NotPresent)
            }
        });
        let errors = errors_for(&results, "production");
        assert!(
            errors.iter().any(|error| error.as_str() == expected),
            "非 UTF-8 {name} は固定文言で警告する: {errors:?}"
        );
        for error in errors {
            assert!(
                !error.contains('\u{fffd}') && !error.as_bytes().contains(&0xff),
                "生バイトが漏洩: {error}"
            );
        }
    }

    // 数値系 env の非 UTF-8 も run() と同じ classify ベースの固定文言警告へ倒す。
    // 値・生バイトはエコーしない（新規テスト関数なし・doctor54 へ追随）。
    for (name, category) in [
        ("RATE_LIMIT_PER_MIN", "rate_limit"),
        ("MAX_CONCURRENT_REQUESTS", "rate_limit"),
        ("OIDC_HTTP_TIMEOUT_SECS", "oidc_http_timeout"),
        (
            "MODERATION_FINALIZE_INTERVAL_SECS",
            "moderation_finalize_interval",
        ),
        ("GRACEFUL_DRAIN_TIMEOUT_SECS", "graceful_drain_timeout"),
    ] {
        let expected = server::numeric_env_non_utf8_warning(name);
        let results = check_all_with(|key: &str| {
            if key == name {
                Err(std::env::VarError::NotUnicode(
                    std::ffi::OsString::from_vec(vec![0xff]),
                ))
            } else {
                Err(std::env::VarError::NotPresent)
            }
        });
        let errors = errors_for(&results, category);
        assert!(
            errors.iter().any(|error| error.as_str() == expected),
            "非 UTF-8 {name} は固定文言で警告する: {errors:?}"
        );
        for error in errors {
            assert!(
                !error.contains('\u{fffd}') && !error.as_bytes().contains(&0xff),
                "生バイトが漏洩: {error}"
            );
        }
    }
}

// --- 3. strict 判定 ----------------------------------------------------

#[test]
fn non_strict_never_fails() {
    assert!(!should_fail(false, 0));
    assert!(!should_fail(false, 1));
    assert!(!should_fail(false, usize::MAX));
}

#[test]
fn strict_fails_only_when_problems_exist() {
    assert!(!should_fail(true, 0));
    assert!(should_fail(true, 1));
    assert!(should_fail(true, 2));
}

#[test]
fn end_to_end_exit_decision_for_mock_only_configuration() {
    let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", "1")]));
    let problems = problem_count(&results);
    assert!(problems > 0, "判定対象の問題が無いテストは無意味");
    assert!(!should_fail(false, problems));
    assert!(should_fail(true, problems));
}
