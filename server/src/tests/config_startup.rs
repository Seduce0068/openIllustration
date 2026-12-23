use super::*;

/// R4-01 / R4-04: 本番相当では OIDC と実 PINATA_JWT が必須。
#[test]
fn test_production_config_fail_closed() {
    // ALLOWED_ORIGINS の本番判定は client と同じ loopback 代替表現も拒否する。
    assert!(crate::is_production_https_origin("https://api.example.org"));
    for bad in [
        "https://localhost.",
        "https://2130706433",
        "https://0x7f000001",
        "https://[::]",
        "https://127.0.0.1:8443",
        "http://api.example.org",
    ] {
        assert!(
            !crate::is_production_https_origin(bad),
            "loopback alternative must be rejected"
        );
    }

    // モック認証が有効な開発環境では警告のみ（既存の開発フローを壊さない）。
    assert!(
        crate::production_config_errors(true, false, common::env::EnvValue::Missing).is_empty()
    );

    // R2-STARTUP: ALLOW_MOCK_AUTH=1 と本番相当設定の併用は、doctor の
    // mock_auth_with_production_config と同じ共有ヘルパで run() の起動ゲートへ渡される。
    // これによりモック経由で任意 user_hash の JWT が発行される状態を防ぐ。
    const MOCK_PROD_ERROR: &str = "ALLOW_MOCK_AUTH is enabled together with production-like settings; do not deploy this configuration";
    let empty_lookup = |_name: &str| Err(std::env::VarError::NotPresent);
    // モック単独（本番相当設定なし）は従来どおり許可。
    assert_eq!(
        crate::mock_auth_with_production_config_error(true, empty_lookup),
        None
    );
    // 本番相当（allow_mock_auth=false）では併用判定自体は発動しない。
    assert_eq!(
        crate::mock_auth_with_production_config_error(false, |name: &str| {
            if name == "JWT_RSA_PRIVATE_KEY_PEM" {
                Ok("dummy".to_string())
            } else {
                Err(std::env::VarError::NotPresent)
            }
        }),
        None
    );
    // OIDC 必須 7 変数のいずれかが存在すれば固定文言で拒否（値はエコーしない）。
    for name in [
        "OIDC_ISSUER",
        "OIDC_CLIENT_ID",
        "OIDC_CLIENT_SECRET",
        "OIDC_REDIRECT_URI",
        "OIDC_AUTHORIZATION_ENDPOINT",
        "OIDC_TOKEN_ENDPOINT",
        "OIDC_JWKS_URI",
    ] {
        let lookup = |key: &str| {
            if key == name {
                Ok("https://issuer.example".to_string())
            } else {
                Err(std::env::VarError::NotPresent)
            }
        };
        assert_eq!(
            crate::mock_auth_with_production_config_error(true, lookup),
            Some(MOCK_PROD_ERROR),
            "OIDC variable {name} must trigger startup refusal"
        );
    }
    // 実値の PINATA_JWT / JWT_RSA_PRIVATE_KEY_PEM も単独で拒否。
    for (name, value) in [
        ("PINATA_JWT", "real-production-jwt"),
        ("JWT_RSA_PRIVATE_KEY_PEM", "-----BEGIN PRIVATE KEY-----"),
    ] {
        let lookup = |key: &str| {
            if key == name {
                Ok(value.to_string())
            } else {
                Err(std::env::VarError::NotPresent)
            }
        };
        assert_eq!(
            crate::mock_auth_with_production_config_error(true, lookup),
            Some(MOCK_PROD_ERROR),
            "{name} must trigger startup refusal"
        );
        assert!(
            !MOCK_PROD_ERROR.contains(value),
            "secret must not be echoed"
        );
    }
    // 開発用 PINATA_JWT 単独は本番相当設定ではないため拒否しない。
    let mock_jwt_lookup = |key: &str| {
        if key == "PINATA_JWT" {
            Ok("mock_jwt".to_string())
        } else {
            Err(std::env::VarError::NotPresent)
        }
    };
    assert_eq!(
        crate::mock_auth_with_production_config_error(true, mock_jwt_lookup),
        None
    );

    // 本番相当では不足を列挙する。
    let errors = crate::production_config_errors(false, false, common::env::EnvValue::Missing);
    assert_eq!(errors.len(), 2);
    assert!(errors.iter().any(|e| e.contains("OIDC")));
    assert!(errors.iter().any(|e| e.contains("PINATA_JWT")));

    assert_eq!(
        crate::production_config_errors(
            false,
            true,
            common::env::EnvValue::Utf8("real-jwt".to_string())
        ),
        Vec::<&str>::new()
    );
    assert!(
        !crate::production_config_errors(false, true, common::env::EnvValue::Utf8(String::new()))
            .is_empty()
    );
    assert!(
        !crate::production_config_errors(
            false,
            true,
            common::env::EnvValue::Utf8("mock_jwt".to_string())
        )
        .is_empty(),
        "the development mock JWT must not be accepted in production"
    );
    // 前後の空白付きモック値も開発用として拒否（値はエコーしない）。
    for mock in [" mock_jwt ", "\tmock_jwt"] {
        assert_eq!(
            crate::production_config_errors(
                false,
                true,
                common::env::EnvValue::Utf8(mock.to_string())
            ),
            vec!["PINATA_JWT is the development mock value"],
            "mock={mock:?} must be rejected without echoing the value"
        );
    }

    // 空白・タブ・改行のみの値も空とみなし fail-closed。固定文言のみで値はエコーしない。
    for blank in [" ", "\t", "\n", "\r\n", " \t\n "] {
        assert_eq!(
            crate::production_config_errors(
                false,
                true,
                common::env::EnvValue::Utf8(blank.to_string())
            ),
            vec!["PINATA_JWT is empty"],
            "blank={blank:?} must be rejected without echoing the value"
        );
    }
    // 非 UTF-8 は common::env 分類器の NonUtf8 として区別され、
    // run() / doctor と同じ固定文言「PINATA_JWT is empty」になる（値はエコーしない）。
    let non_utf8 = common::env::classify(Err::<String, _>(std::env::VarError::NotUnicode(
        std::ffi::OsString::from_vec(vec![0xff]),
    )));
    assert_eq!(non_utf8, common::env::EnvValue::NonUtf8);
    assert_eq!(
        crate::production_config_errors(false, true, non_utf8),
        vec!["PINATA_JWT is empty"]
    );

    // R2-ENV: LOG_FORMAT は未設定 / json / text（大小文字不問）のみ受理し、
    // タイポ・非 UTF-8 は共通の固定文言へ倒す（値・生バイトはエコーしない）。
    assert_eq!(
        crate::log_format_state(common::env::EnvValue::Missing),
        crate::LogFormatState::Text
    );
    for value in ["json", "JSON", "text", "TeXt"] {
        assert_eq!(
            crate::log_format_state(common::env::EnvValue::Utf8(value.to_string())),
            if value.eq_ignore_ascii_case("json") {
                crate::LogFormatState::Json
            } else {
                crate::LogFormatState::Text
            },
            "value={value}"
        );
    }
    for value in ["jsonn", "xml", ""] {
        assert_eq!(
            crate::log_format_state(common::env::EnvValue::Utf8(value.to_string())),
            crate::LogFormatState::Invalid,
            "value={value:?}"
        );
    }
    assert_eq!(
        crate::log_format_state(common::env::EnvValue::NonUtf8),
        crate::LogFormatState::Invalid
    );
    assert_eq!(
        crate::LOG_FORMAT_INVALID_WARNING,
        "LOG_FORMAT must be json or text; using text (invalid value)"
    );

    // 実値は従来どおり警告なし（前後の空白があっても非空なら許可）。
    assert!(
        crate::production_config_errors(
            false,
            true,
            common::env::EnvValue::Utf8("  real-jwt  ".to_string())
        )
        .is_empty()
    );

    // R2-PINATA: 共有ヘルパ pinata_jwt_production_error の直接アサーション。
    // 3 固定文言・非エコー・実値の受理を production_config_errors と同じ基準で検証する。
    assert_eq!(
        crate::pinata_jwt_production_error(&common::env::EnvValue::Missing),
        Some("PINATA_JWT is not configured")
    );
    assert_eq!(
        crate::pinata_jwt_production_error(&common::env::EnvValue::NonUtf8),
        Some("PINATA_JWT is empty")
    );
    for blank in [" ", "\t", "\n", " \t\n "] {
        assert_eq!(
            crate::pinata_jwt_production_error(&common::env::EnvValue::Utf8(blank.to_string())),
            Some("PINATA_JWT is empty"),
            "blank={blank:?} must be rejected without echoing the value"
        );
    }
    for mock in ["mock_jwt", " mock_jwt ", "\tmock_jwt"] {
        assert_eq!(
            crate::pinata_jwt_production_error(&common::env::EnvValue::Utf8(mock.to_string())),
            Some("PINATA_JWT is the development mock value"),
            "mock={mock:?} must be rejected without echoing the value"
        );
    }
    assert_eq!(
        crate::pinata_jwt_production_error(&common::env::EnvValue::Utf8("real-jwt".to_string())),
        None
    );
    // pinata_jwt_production_like は共有判定の is_none() に委譲済み（実値のみ受理）。
    assert!(crate::pinata_jwt_production_like(
        common::env::EnvValue::Utf8("real-jwt".to_string())
    ));
    assert!(!crate::pinata_jwt_production_like(
        common::env::EnvValue::Utf8(" mock_jwt ".to_string())
    ));

    // P1-PINATA: 起動時解決は doctor と同じ判定で、実トークンのみ Some を返す。
    // 未設定・非 UTF-8・空白のみ・モック値は None（モック経路）へ倒す（値はエコーしない）。
    assert_eq!(
        crate::resolve_pinata_jwt(common::env::EnvValue::Missing),
        None
    );
    assert_eq!(
        crate::resolve_pinata_jwt(common::env::EnvValue::NonUtf8),
        None
    );
    for rejected in ["", " ", "\tmock_jwt\n", "mock_jwt"] {
        assert_eq!(
            crate::resolve_pinata_jwt(common::env::EnvValue::Utf8(rejected.to_string())),
            None,
            "rejected={rejected:?}"
        );
    }
    assert_eq!(
        crate::resolve_pinata_jwt(common::env::EnvValue::Utf8("real-jwt".to_string())),
        Some("real-jwt".to_string())
    );

    // R2-DBURL-SERVER: 本番相当では DATABASE_URL が必須（既定なし、値はエコーしない）。
    assert_eq!(
        crate::production_database_url_error(false, common::env::EnvValue::Missing),
        Some("DATABASE_URL is not configured (required in production)")
    );
    assert_eq!(
        crate::production_database_url_error(false, common::env::EnvValue::NonUtf8),
        Some("DATABASE_URL is not valid UTF-8")
    );
    for blank in [" ", "\t", "\n", " \t\n "] {
        assert_eq!(
            crate::production_database_url_error(
                false,
                common::env::EnvValue::Utf8(blank.to_string())
            ),
            Some("DATABASE_URL is empty"),
            "blank={blank:?} must be rejected without echoing the value"
        );
    }
    assert_eq!(
        crate::production_database_url_error(
            false,
            common::env::EnvValue::Utf8("file:local.db".to_string())
        ),
        Some("DATABASE_URL must be an absolute local file path in production"),
        "the old relative default must be rejected in production"
    );
    assert_eq!(
        crate::production_database_url_error(
            false,
            common::env::EnvValue::Utf8("  file:local.db  ".to_string())
        ),
        Some("DATABASE_URL must be an absolute local file path in production"),
        "the old relative default with spaces must be rejected in production"
    );
    assert_eq!(
        crate::production_database_url_error(
            false,
            common::env::EnvValue::Utf8("file:./data.db".to_string())
        ),
        Some("DATABASE_URL must be an absolute local file path in production"),
        "any relative file path must be rejected in production"
    );
    // R2-DENY-IGNORE: 本番相当ではリモート DSN をゲートで拒否する（fail-closed）。
    // 値やトークンはエコーせず、固定文言のみを返す。
    for remote in [
        "libsql://db.example.invalid:443/main?token=dummy-token",
        "https://db.example.invalid/main",
        "http://db.example.invalid/main",
        "wss://db.example.invalid/main",
        "foo://db.example.invalid/main",
        "  libsql://db.example.invalid:443/main  ",
    ] {
        assert_eq!(
            crate::production_database_url_error(
                false,
                common::env::EnvValue::Utf8(remote.to_string())
            ),
            Some("DATABASE_URL remote DSN is not permitted in production"),
            "remote DSN must be rejected in production: {remote:?}"
        );
    }
    // 絶対パスの file: URL は本番でも受理。前後空白付きも trim 後の判定で受理し、
    // run() 側も同じ trim を適用して接続 URL へ空白が残らないことを検証する。
    for raw in [
        "file:/var/lib/openillustration/local.db",
        "  file:/var/lib/openillustration/local.db  ",
    ] {
        assert_eq!(
            crate::production_database_url_error(
                false,
                common::env::EnvValue::Utf8(raw.to_string())
            ),
            None,
            "absolute path must be accepted: {raw:?}"
        );
        assert_eq!(raw.trim(), "file:/var/lib/openillustration/local.db");
    }
    // 開発（mock 有効）では従来どおり全て受理（未設定・旧既定も許容）。
    for value in [
        common::env::EnvValue::Missing,
        common::env::EnvValue::NonUtf8,
        common::env::EnvValue::Utf8("file:local.db".to_string()),
    ] {
        assert_eq!(crate::production_database_url_error(true, value), None);
    }

    // R1-CF: AUDIT_EXPECT_ROOT を起動ゲートへ昇格。共有ヘルパの判定を直接検証する。
    const AUDIT_ROOT_ERROR: &str =
        "AUDIT_EXPECT_ROOT is required in production (a hex Merkle root)";
    assert_eq!(
        crate::production_audit_expect_root_error(false, common::env::EnvValue::Missing),
        Some(AUDIT_ROOT_ERROR)
    );
    let non_utf8_root = common::env::classify(Err::<String, _>(std::env::VarError::NotUnicode(
        std::ffi::OsString::from_vec(vec![0xff]),
    )));
    assert_eq!(non_utf8_root, common::env::EnvValue::NonUtf8);
    assert_eq!(
        crate::production_audit_expect_root_error(false, non_utf8_root),
        Some(AUDIT_ROOT_ERROR)
    );
    // ADR-0013 P2: 64hex 固定へ厳密化。1文字・奇数長・63桁・65桁・非hex を拒否する。
    let short_63 = "a".repeat(63);
    let long_65 = "a".repeat(65);
    let non_hex_64 = "g".repeat(64);
    for invalid in [
        "",
        " \t ",
        "deadbeefcafebabe-nothex-ZZZZ",
        "  ABCDEF0123456789  ",
        "a",
        "abc",
        short_63.as_str(),
        long_65.as_str(),
        non_hex_64.as_str(),
    ] {
        assert_eq!(
            crate::production_audit_expect_root_error(
                false,
                common::env::EnvValue::Utf8(invalid.to_string())
            ),
            Some(AUDIT_ROOT_ERROR),
            "invalid root must be rejected without echoing: {invalid:?}"
        );
        assert!(!crate::is_hex_merkle_root(invalid));
    }
    // 64桁のみ受理（小文字・大文字・混在を許容）。
    let valid_lower = "ab".repeat(32);
    let valid_upper = "AB".repeat(32);
    let valid_mixed = format!("{}{}", "a".repeat(32), "B".repeat(32));
    for valid in [
        valid_lower.as_str(),
        valid_upper.as_str(),
        valid_mixed.as_str(),
    ] {
        assert!(crate::is_hex_merkle_root(valid));
        assert_eq!(
            crate::production_audit_expect_root_error(
                false,
                common::env::EnvValue::Utf8(valid.to_string())
            ),
            None
        );
    }
    // 開発（mock 有効）では従来どおり全て受理。
    for value in [
        common::env::EnvValue::Missing,
        common::env::EnvValue::NonUtf8,
        common::env::EnvValue::Utf8(String::new()),
    ] {
        assert_eq!(crate::production_audit_expect_root_error(true, value), None);
    }

    // ADR-0013 P2: DB シンボリックパスの境界（本番拒否 / 開発許容 / ロックは実パス共有）。
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let as_str = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let dir = std::env::temp_dir().join(format!(
            "openillustration_p2_dbsymlink_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir for db symlink test");
        let real_db = dir.join("real.db");
        std::fs::write(&real_db, b"db").expect("seed real db");
        let alias_db = dir.join("alias.db");
        symlink(&real_db, &alias_db).expect("create db symlink");

        // 本番相当（mock 無効）では symlink パスを固定文言で拒否（値・パスは非エコー）。
        assert_eq!(
            crate::production_database_symlink_error(false, &as_str(&alias_db)),
            Some(crate::DATABASE_SYMLINK_REJECTED)
        );
        assert!(!crate::DATABASE_SYMLINK_REJECTED.contains("alias"));
        // 通常ファイル・存在しないパスは symlink ではないので受理。
        assert_eq!(
            crate::production_database_symlink_error(false, &as_str(&real_db)),
            None
        );
        assert_eq!(
            crate::production_database_symlink_error(false, &as_str(&dir.join("missing.db"))),
            None
        );
        // 開発（mock 有効）では従来どおり symlink も受理。
        assert_eq!(
            crate::production_database_symlink_error(true, &as_str(&alias_db)),
            None
        );

        // canonicalize 後の実パスからロックを導出するため、別 symlink 経由でも同一ロック。
        let lock_from_alias = crate::database_lock_path(&as_str(&alias_db));
        let lock_from_real = crate::database_lock_path(&as_str(&real_db));
        assert_eq!(lock_from_alias, lock_from_real);
        assert!(lock_from_alias.ends_with("real.db.instance.lock"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // R2-AGE-ORIGINS: ALLOWED_ORIGINS を本番起動ゲートへ昇格。共有ヘルパの直接検証。
    const ORIGINS_ERROR: &str = "ALLOWED_ORIGINS has no valid http(s) origin (unset, empty, or all entries invalid) while mock auth is disabled; all CORS origins are rejected";
    let non_utf8_origins = || {
        common::env::classify(Err::<String, _>(std::env::VarError::NotUnicode(
            std::ffi::OsString::from_vec(vec![0xff]),
        )))
    };
    // 開発（mock 有効）では値の有無を問わず受理（後方互換）。
    for value in [
        common::env::EnvValue::Missing,
        non_utf8_origins(),
        common::env::EnvValue::Utf8(String::new()),
        common::env::EnvValue::Utf8("localhost:8080, null".to_string()),
    ] {
        assert_eq!(crate::production_allowed_origins_error(true, value), None);
    }
    // 本番相当では未設定・非 UTF-8・空・全不正を固定文言で拒否（値・生バイトはエコーしない）。
    for value in [
        common::env::EnvValue::Missing,
        non_utf8_origins(),
        common::env::EnvValue::Utf8(String::new()),
        common::env::EnvValue::Utf8(" , , ".to_string()),
        common::env::EnvValue::Utf8("localhost:8080, null, ftp://x".to_string()),
    ] {
        assert_eq!(
            crate::production_allowed_origins_error(false, value),
            Some(ORIGINS_ERROR)
        );
    }
    // 本番相当は https かつオリジンのみ。http / userinfo / path / query /
    // loopback は client の is_https_non_local_origin と同じ基準で拒否する。
    for invalid in [
        "http://example.jp",
        "https://user@example.jp",
        "https://example.jp/v1",
        "https://example.jp/?key=1",
        "https://example.jp#top",
        "https://127.0.0.1:8443",
        "https://[::1]:8443",
        "https://0.0.0.0",
        "https://LOCALHOST",
        "http://localhost:8080, null",
    ] {
        assert_eq!(
            crate::production_allowed_origins_error(
                false,
                common::env::EnvValue::Utf8(invalid.to_string())
            ),
            Some(ORIGINS_ERROR),
            "invalid={invalid:?}"
        );
    }
    // 有効な https オリジンが1つでもあれば受理（不正要素が混じっても捨てて残す）。
    for valid in [
        "https://example.jp",
        "https://api.example.org:8443",
        "http://localhost:8080, https://example.jp",
        "https://example.jp/, null",
    ] {
        assert_eq!(
            crate::production_allowed_origins_error(
                false,
                common::env::EnvValue::Utf8(valid.to_string())
            ),
            None,
            "valid={valid:?}"
        );
    }
}

/// T-01: IPFS ゲートウェイ設定の既定値と無効要素の除外。
#[test]
fn test_ipfs_gateway_configuration() {
    let defaults = crate::ipfs_gateways(None);
    assert_eq!(defaults.len(), 3);
    assert!(defaults.iter().all(|gateway| gateway.contains("{cid}")));

    let parsed = crate::ipfs_gateways(Some(
        "http://a.example/{cid}, ,http://b.example/no-placeholder,http://c.example/{cid}",
    ));
    assert_eq!(
        parsed,
        vec!["http://a.example/{cid}", "http://c.example/{cid}"]
    );

    assert!(crate::ipfs_gateways(Some("")).is_empty());
    assert!(crate::ipfs_gateways(Some("ftp://a.example/{cid}")).is_empty());
    assert!(crate::ipfs_gateways(Some("file:///tmp/{cid}")).is_empty());
}

/// T-01: IPFS タイムアウトの既定値と不正値のフォールバック。
#[test]
fn test_ipfs_timeout_configuration() {
    assert_eq!(crate::ipfs_timeout(None), Duration::from_secs(15));
    assert_eq!(crate::ipfs_timeout(Some("3")), Duration::from_secs(3));
    assert_eq!(crate::ipfs_timeout(Some("0")), Duration::from_secs(15));
    assert_eq!(crate::ipfs_timeout(Some("bad")), Duration::from_secs(15));
    assert_eq!(crate::ipfs_timeout(Some("301")), Duration::from_secs(15));
    assert_eq!(crate::ipfs_timeout(Some("300")), Duration::from_secs(300));
}

/// R4-03: OIDC HTTP タイムアウトは 1〜60 秒の範囲で設定する。
#[test]
fn test_oidc_http_timeout_configuration() {
    assert_eq!(crate::oidc_http_timeout(None), Duration::from_secs(10));
    assert_eq!(
        crate::oidc_http_timeout(Some("30")),
        Duration::from_secs(30)
    );
    assert_eq!(crate::oidc_http_timeout(Some("1")), Duration::from_secs(1));
    assert_eq!(
        crate::oidc_http_timeout(Some("60")),
        Duration::from_secs(60)
    );
    assert_eq!(crate::oidc_http_timeout(Some("0")), Duration::from_secs(10));
    assert_eq!(
        crate::oidc_http_timeout(Some("61")),
        Duration::from_secs(10)
    );
    assert_eq!(
        crate::oidc_http_timeout(Some("bad")),
        Duration::from_secs(10)
    );
}

#[test]
fn test_ipfs_max_attempts_configuration() {
    assert_eq!(crate::ipfs_max_attempts(None), 1);
    assert_eq!(crate::ipfs_max_attempts(Some("3")), 3);
    assert_eq!(crate::ipfs_max_attempts(Some("0")), 1);
    assert_eq!(crate::ipfs_max_attempts(Some("6")), 1);
    assert_eq!(crate::ipfs_max_attempts(Some("bad")), 1);
    assert_eq!(crate::ipfs_max_attempts(Some("5")), 5);
}

/// `JPKI_TRUST_ANCHOR` は PEM 内容を受理し、未設定は None、非 UTF-8 と読めないパスは拒否する。
#[test]
fn test_jpki_trust_anchor_configuration() {
    use common::env::EnvValue;

    assert!(
        crate::load_jpki_trust_anchor(&EnvValue::Missing)
            .unwrap()
            .is_none()
    );
    assert!(
        crate::load_jpki_trust_anchor(&EnvValue::Utf8("   ".to_string()))
            .unwrap()
            .is_none()
    );
    // 非 UTF-8 を未設定と混同すると、設定したつもりで無効化されるため起動拒否へ倒す。
    assert!(crate::load_jpki_trust_anchor(&EnvValue::NonUtf8).is_err());
    assert!(
        crate::load_jpki_trust_anchor(&EnvValue::Utf8("/nonexistent/jpki-root.pem".to_string()))
            .is_err()
    );

    let key = rcgen::KeyPair::generate().unwrap();
    let params = rcgen::CertificateParams::new(vec!["anchor.jpki.test".to_string()]).unwrap();
    let pem = params.self_signed(&key).unwrap().pem();
    assert!(
        crate::load_jpki_trust_anchor(&EnvValue::Utf8(pem))
            .unwrap()
            .is_some()
    );
}

/// ログ用 URL から userinfo と query を除去する。
#[test]
fn test_redact_url_removes_credentials_and_query() {
    assert_eq!(
        crate::redact_url("https://user:pass@example.com/path?token=secret"),
        "https://example.com/path"
    );
    assert_eq!(
        crate::redact_url("https://example.com/path?token=secret"),
        "https://example.com/path"
    );
    assert_eq!(crate::redact_url("not a url?token=secret"), "not a url");
    // フラグメント側の秘密も除去する（パース成功・失敗の両経路）。
    assert_eq!(
        crate::redact_url("https://example.com/path?token=secret#frag=secret"),
        "https://example.com/path"
    );
    assert_eq!(
        crate::redact_url("https://example.com/path#frag=secret"),
        "https://example.com/path"
    );
    assert_eq!(crate::redact_url("not a url#token=secret"), "not a url");
    // パース失敗する userinfo 付き URL でも認証情報とクエリを除去する。
    let redacted = crate::redact_url("https://user:pass@exa mple.com/path?token=x");
    assert!(!redacted.contains("user:pass"));
    assert!(!redacted.contains("token=x"));
    assert_eq!(redacted, "https://exa mple.com/path");
    // userinfo 内に '?' / '#' を含むパース失敗 URL でも authority を先に切り出すため、
    // userinfo の一部がクエリ/フラグメントとして残存しない。
    assert_eq!(
        crate::redact_url("https://user:pa?ss@exa mple.com/path"),
        "https://exa mple.com/path"
    );
    assert_eq!(
        crate::redact_url("https://user:p#ss@exa mple.com/path?token=x"),
        "https://exa mple.com/path"
    );
    // パース失敗時も authority 内に '@' が無ければ userinfo 除去を行わず、
    // パス内の '@' は残す。
    assert_eq!(
        crate::redact_url("https://exa mple.com/path@item?token=x"),
        "https://exa mple.com/path@item"
    );
    // file スキームでは set_username/set_password が Err を返すため、
    // 第93ラウンドの fallback 分岐へ入り、userinfo/query が除去される。
    let file_redacted = crate::redact_url("file://user:pass@host/path?token=secret");
    assert!(!file_redacted.contains("user:pass"), "{file_redacted}");
    assert!(!file_redacted.contains("token=secret"), "{file_redacted}");
}

/// ALLOWED_ORIGINS の警告用マスクはオリジン値そのものを漏らさない。
#[test]
fn test_redact_origin_does_not_leak_value() {
    let origin = "https://secret-origin.example.com:8443/path?token=secret";
    let masked = crate::redact_origin(origin);
    assert!(!masked.contains(origin));
    assert!(!masked.contains("secret-origin.example.com"));
    assert!(!masked.contains("8443"));
    assert!(!masked.contains("token=secret"));
    assert_eq!(masked, crate::redact_origin("https://another.invalid"));
}

/// CID は厳密形式のみ受理し、パス注入文字列と旧ダミー CID を拒否する。
#[test]
fn test_cid_validation_rejects_path_characters() {
    // 有効な CIDv0 / CIDv1 は受理する。
    assert!(crate::is_safe_cid(
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5AXQfD"
    ));
    assert!(crate::is_safe_cid(
        "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
    ));
    // 旧ダミー CID は base58 長・文字集合が不正なため拒否する。
    assert!(!crate::is_safe_cid("QmTestCID"));
    assert!(!crate::is_safe_cid("QmValid"));
    assert!(!crate::is_safe_cid("QmPayTest"));
    assert!(!crate::is_safe_cid(
        "QmNoSuchContent000000000000000000000000000000"
    ));
    // `/`, `..`, `?`, `#` などの注入文字列は厳密形式検証に包含されて拒否される。
    assert!(!crate::is_safe_cid("../etc/passwd"));
    assert!(!crate::is_safe_cid("Qm?x=1"));
    assert!(!crate::is_safe_cid("Qm#fragment"));
    assert!(!crate::is_safe_cid("Qm/extra"));
    assert!(!crate::is_safe_cid(""));
    assert!(!crate::is_safe_cid(&"a".repeat(129)));
}

/// 開発用モックの pin_to_ipfs が発行する CID が厳密検証を通過することを担保する。
#[test]
fn test_mock_pin_cid_is_valid_and_unique() {
    let first = crate::mock_cid_for_data(b"hello");
    let second = crate::mock_cid_for_data(b"world");
    assert_eq!(first.len(), 46);
    assert!(
        crate::is_safe_cid(&first),
        "mock CID must be a valid CIDv0: {first}"
    );
    assert!(
        crate::is_safe_cid(&second),
        "mock CID must be a valid CIDv0: {second}"
    );
    assert_ne!(first, second, "different data must produce different CIDs");
    assert_eq!(
        first,
        crate::mock_cid_for_data(b"hello"),
        "same data must produce the same CID"
    );
}

/// PINATA_JWT は起動時に `AppState` へ確定し、リクエスト毎の `read_env` は廃止された。
/// プロセス環境に実トークン風の値が残っていても、`AppState` が None ならモック経路を
/// 通り外部 Pinata API へ送信しないことを検証する（値はエコーしない）。
#[tokio::test]
async fn test_pin_to_ipfs_accepts_whitespace_decorated_mock_jwt() {
    let _env_guard = ENV_LOCK.lock().await;

    // モック判定が壊れて外部へ送ろうとしても、到達不能なローカルプロキシで
    // 即座に失敗させ、テストが外部 Pinata API へ到達しないことを保証する。
    let mut state = (*rate_limit_test_state(1000).await).clone();
    state.http_client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::https("http://127.0.0.1:1").expect("valid proxy URL"))
        .build()
        .expect("build no-network HTTP client");
    // 起動時解決の結果（None = モック経路）だけが参照される。
    state.pinata_jwt = None;

    let data = b"whitespace-decorated-mock-jwt";
    let expected = crate::mock_cid_for_data(data);

    // 既存の完全一致 "mock_jwt" も壊さず、空白・タブ・改行装飾でもモック CID を返す。
    for jwt in ["mock_jwt", " mock_jwt ", "\tmock_jwt\n"] {
        assert_eq!(
            crate::resolve_pinata_jwt(common::env::EnvValue::Utf8(jwt.to_string())),
            None,
            "mock JWT {jwt:?} must not be resolved as a production token"
        );
        test_set_env("PINATA_JWT", jwt);
        let cid = crate::pin_to_ipfs(&state, data.to_vec(), "test.txt")
            .await
            .unwrap_or_else(|e| panic!("mock JWT {jwt:?} must not hit Pinata API: {e}"));
        assert_eq!(cid, expected, "mock JWT {jwt:?} must return the mock CID");
    }

    // 実トークン風の値を環境へ置いても、AppState が None ならモック経路のまま。
    test_set_env("PINATA_JWT", "real-jwt-in-environment");
    let cid = crate::pin_to_ipfs(&state, data.to_vec(), "test.txt")
        .await
        .expect("environment must not override the startup-resolved value");
    assert_eq!(cid, expected);

    test_remove_env("PINATA_JWT");
}

/// Pinata の外部レスポンスが不正な `IpfsHash` を返した場合、保存前に拒否する。
/// mutation で `is_safe_cid` 検証を外すと不正ケースが通って失敗する。
#[test]
fn test_pinata_response_rejects_invalid_ipfs_hash() {
    let valid = crate::mock_cid_for_data(b"valid");
    assert_eq!(
        crate::cid_from_pinata_response(&json!({ "IpfsHash": valid.clone() })).unwrap(),
        valid
    );

    for bad in ["QmTestCID", "../etc/passwd", "Qm?x=1", ""] {
        let err = crate::cid_from_pinata_response(&json!({ "IpfsHash": bad }))
            .expect_err("invalid CID from Pinata must be rejected");
        assert!(
            matches!(&err, AppError::Internal(_)),
            "unexpected error: {err:?}"
        );
    }
    // 欠落・非文字列も Internal（HTTP 側のエラーと同じ扱い）。
    assert!(matches!(
        crate::cid_from_pinata_response(&json!({})),
        Err(AppError::Internal(_))
    ));
    assert!(matches!(
        crate::cid_from_pinata_response(&json!({ "IpfsHash": 42 })),
        Err(AppError::Internal(_))
    ));
}

/// SEC-04: 500系エラーの内部詳細は既定で隠し、注入値が真のときだけ公開する。
/// `EXPOSE_INTERNAL_ERRORS` は起動時に一度だけ解釈して `AppState` へ保持し、
/// リクエストではその注入値だけを参照する（環境変数書き換え・`ENV_LOCK` 依存を廃止）。
#[tokio::test]
async fn test_internal_error_details_visibility() {
    async fn error_body() -> (StatusCode, String) {
        let response = AppError::Internal("no such table: users".to_string()).into_response();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    // 注入スコープ外（ミドルウェア未適用）は安全側の false。
    let (status, text) = error_body().await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !text.contains("no such table"),
        "details must be hidden: {text}"
    );
    assert!(
        text.contains("Internal server error"),
        "generic message expected: {text}"
    );

    // AppState から注入された値と同じ真偽値で状態を切り替える（環境変数は触らない）。
    for expose in [false, true] {
        let (status, text) = crate::EXPOSE_INTERNAL_ERRORS
            .scope(expose, error_body())
            .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            text.contains("no such table"),
            expose,
            "injected expose={expose} must control visibility: {text}"
        );
        assert_eq!(
            text.contains("Internal server error"),
            !expose,
            "generic message must appear only when masked: {text}"
        );
    }

    // internal_error_body は注入値だけを参照する（per-request の env 読みは存在しない）。
    assert_eq!(
        crate::internal_error_body("injected-detail".to_string(), true),
        "injected-detail"
    );
    assert_eq!(
        crate::internal_error_body("injected-detail".to_string(), false),
        "Internal server error"
    );

    // 起動時検証側の分類: 非 UTF-8 は Invalid で、Valid(true) として扱われない。
    let non_utf8 = common::env::classify(Err::<String, _>(std::env::VarError::NotUnicode(
        std::ffi::OsString::from_vec(vec![0xff]),
    )));
    assert_eq!(non_utf8, common::env::EnvValue::NonUtf8);
    assert_eq!(
        common::env::bool_env_state(non_utf8),
        common::env::BoolEnvState::Invalid
    );
}
