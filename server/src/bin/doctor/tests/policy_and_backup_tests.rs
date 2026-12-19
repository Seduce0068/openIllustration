use super::*;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;

// --- 2g. AUDIT_EXPECT_ROOT --------------------------------------------

#[test]
fn audit_expect_root_warns_in_production_without_disclosing_value() {
    const EXPECTED: &str = "AUDIT_EXPECT_ROOT is required in production (a hex Merkle root)";
    const INVALID: &str =
        "deadbeefcafebabe0123456789abcdefdeadbeefcafebabe0123456789abcdef-nothex-ZZZZ";
    // 本番相当（mock 無効）: 未設定・空白のみ・不正 hex は警告。
    let scenarios: [&[(&str, &str)]; 4] = [
        &[],
        &[("AUDIT_EXPECT_ROOT", "")],
        &[("AUDIT_EXPECT_ROOT", " \t ")],
        &[("AUDIT_EXPECT_ROOT", INVALID)],
    ];
    for pairs in scenarios {
        let results = check_all_with(lookup_from(pairs));
        let errors = errors_for(&results, "audit_expect_root");
        assert_eq!(errors.len(), 1, "pairs={pairs:?}, errors={errors:?}");
        // 固定文言なので設定値は一切含まれない（値のエコーなし）。
        assert_eq!(errors[0], EXPECTED, "pairs={pairs:?}");
        assert!(!errors[0].contains(INVALID), "設定値が漏洩: {}", errors[0]);
    }
    // 有効 hex は警告なし（生値判定のため前後の空白は許容しない）。
    for value in [
        "deadbeefcafebabe0123456789abcdefdeadbeefcafebabe0123456789abcdef",
        "0123456789abcdefdeadbeefcafebabe0123456789abcdefdeadbeefcafebabe",
        "ABCDEF0123456789DEADBEEFCAFEBABEABCDEF0123456789DEADBEEFCAFEBABE",
    ] {
        let results = check_all_with(lookup_from(&[("AUDIT_EXPECT_ROOT", value)]));
        assert!(
            errors_for(&results, "audit_expect_root").is_empty(),
            "value={value}"
        );
    }
    // 前後空白付き hex は生値へ hex 判定するため警告（backup-rotate と統一）。
    // 固定文言なので設定値は一切含まれない（値のエコーなし）。
    const PADDED: &str = "  ABCDEF0123456789DEADBEEFCAFEBABEABCDEF0123456789DEADBEEFCAFEBABE  ";
    let results = check_all_with(lookup_from(&[("AUDIT_EXPECT_ROOT", PADDED)]));
    let errors = errors_for(&results, "audit_expect_root");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(errors[0], EXPECTED);
    assert!(!errors[0].contains("ABCDEF"), "設定値が漏洩: {}", errors[0]);
    // mock 有効時は開発環境として警告しない（後方互換を維持）。
    for value in [
        "",
        INVALID,
        "deadbeefcafebabe0123456789abcdefdeadbeefcafebabe0123456789abcdef",
    ] {
        let results = check_all_with(lookup_from(&[
            ("ALLOW_MOCK_AUTH", "1"),
            ("AUDIT_EXPECT_ROOT", value),
        ]));
        assert!(
            errors_for(&results, "audit_expect_root").is_empty(),
            "value={value}"
        );
    }
    let results = check_all_with(lookup_from(&[("ALLOW_MOCK_AUTH", "1")]));
    assert!(errors_for(&results, "audit_expect_root").is_empty());

    // 共有ヘルパ production_audit_expect_root_error の直接アサーション（起動ゲートと同一判定）。
    assert_eq!(
        production_audit_expect_root_error(false, common::env::EnvValue::Missing),
        Some(EXPECTED)
    );
    let non_utf8 = common::env::classify(Err::<String, _>(std::env::VarError::NotUnicode(
        std::ffi::OsString::from_vec(vec![0xff]),
    )));
    assert_eq!(
        production_audit_expect_root_error(false, non_utf8),
        Some(EXPECTED)
    );
    for value in [
        "deadbeefcafebabe0123456789abcdefdeadbeefcafebabe0123456789abcdef",
        "0123456789abcdefdeadbeefcafebabe0123456789abcdefdeadbeefcafebabe",
        "ABCDEF0123456789DEADBEEFCAFEBABEABCDEF0123456789DEADBEEFCAFEBABE",
    ] {
        assert_eq!(
            production_audit_expect_root_error(
                false,
                common::env::EnvValue::Utf8(value.to_string())
            ),
            None,
            "value={value}"
        );
    }
    // 前後空白付き hex は trim しないため不正（backup-rotate と統一）。
    assert_eq!(
        production_audit_expect_root_error(false, common::env::EnvValue::Utf8(PADDED.to_string())),
        Some(EXPECTED)
    );
    // 開発（mock 有効）では値の有無を問わず受理（後方互換）。
    for value in [
        common::env::EnvValue::Missing,
        common::env::EnvValue::NonUtf8,
        common::env::EnvValue::Utf8(PADDED.to_string()),
    ] {
        assert_eq!(production_audit_expect_root_error(true, value), None);
    }
}

// --- 2h. 明示設定必須と必須設定値の充足結果の整合 ----------------------

#[test]
fn age_policy_flag_only_warns_without_disclosing_values() {
    // TZ を明示して基準日警告を除き、未充足警告だけを検証する。
    for value in ["1", "true", "TRUE"] {
        let results = check_all_with(lookup_from(&[
            ("AGE_REQUIRE_EXPLICIT_CONFIGURATION", value),
            ("TZ", "Asia/Tokyo"),
        ]));
        let errors = errors_for(&results, "age_policy");
        assert_eq!(errors.len(), 1, "value={value}, errors={errors:?}");
        assert_eq!(errors[0], AGE_POLICY_UNSATISFIED_WARNING, "value={value}");
    }
    // 非 UTF-8 は「未設定」ではなく Invalid として age_policy カテゴリへ
    // 受理値列挙の固定文言警告を出す。生バイトはエコーしない（件数は不変）。
    let results = check_all_with(|name: &str| match name {
        "AGE_REQUIRE_EXPLICIT_CONFIGURATION" => Err(std::env::VarError::NotUnicode(
            std::ffi::OsString::from_vec(vec![0xff]),
        )),
        "TZ" => Ok("Asia/Tokyo".to_string()),
        _ => Err(std::env::VarError::NotPresent),
    });
    let errors = errors_for(&results, "age_policy");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(
        errors[0],
        "AGE_REQUIRE_EXPLICIT_CONFIGURATION must be a boolean (1/0/true/false)"
    );
    assert!(!errors[0].contains('\u{fffd}'), "生バイトを文字列化しない");
    // 廃止した手動フラグは単独では警告を生じない（充足判定に使わない）。
    let results = check_all_with(lookup_from(&[
        ("AGE_POLICY_CONFIGURED", "1"),
        ("TZ", "Asia/Tokyo"),
    ]));
    assert!(errors_for(&results, "age_policy").is_empty());
}

#[test]
fn age_policy_flag_with_explicit_values_has_no_warning() {
    // 必須設定値が 1 つでも充足していれば未充足警告は出ない。
    // TZ は対象地域 JP に合わせて明示し、基準日警告を混入させない。
    let scenarios: [&[(&str, &str)]; 3] = [
        &[
            ("AGE_REQUIRE_EXPLICIT_CONFIGURATION", "1"),
            ("AGE_DEFAULT_MINIMUM", "20"),
            ("TZ", "Asia/Tokyo"),
        ],
        &[
            ("AGE_REQUIRE_EXPLICIT_CONFIGURATION", "1"),
            ("AGE_TARGET_REGIONS", "JP"),
            ("TZ", "Asia/Tokyo"),
        ],
        &[
            ("AGE_REQUIRE_EXPLICIT_CONFIGURATION", "1"),
            ("AGE_COUNTRY_OVERRIDES", "JP=20"),
            ("TZ", "Asia/Tokyo"),
        ],
    ];
    for pairs in scenarios {
        let results = check_all_with(lookup_from(pairs));
        assert!(
            errors_for(&results, "age_policy").is_empty(),
            "pairs={pairs:?}"
        );
    }
}

#[test]
fn age_policy_flag_unset_keeps_existing_behavior() {
    // TZ を明示して基準日警告を除き、明示設定必須が無効な場合の挙動を検証する。
    // require 未設定なら必須設定値が既定でも警告しない。
    let results = check_all_with(lookup_from(&[("TZ", "Asia/Tokyo")]));
    assert!(errors_for(&results, "age_policy").is_empty());
    // 設定値だけ明示されていても警告しない。
    let results = check_all_with(lookup_from(&[
        ("AGE_TARGET_REGIONS", "JP"),
        ("TZ", "Asia/Tokyo"),
    ]));
    assert!(errors_for(&results, "age_policy").is_empty());
    // require=1 のみなら必須設定値が未充足で、年齢判定は 403・doctor は警告する。
    let results = check_all_with(lookup_from(&[
        ("AGE_REQUIRE_EXPLICIT_CONFIGURATION", "1"),
        ("TZ", "Asia/Tokyo"),
    ]));
    assert_eq!(
        errors_for(&results, "age_policy"),
        vec![AGE_POLICY_UNSATISFIED_WARNING.to_string()]
    );
}

// --- 2i. バックアップ設定と基準日（TZ）の診断 ---------------------------

#[test]
fn production_backup_misconfiguration_warns_without_disclosing_values() {
    // 本番相当（mock 無効）で、BACKUP_GPG_RECIPIENT 未設定・OFFSITE 片方設定・
    // ALERT_CMD 実行不可を固定文言で警告する。設定値はエコーしない。
    const ALERT: &str = "/no/such/alert-command-for-doctor-test";
    let results = check_all_with(lookup_from(&[
        ("OFFSITE_COPY_CMD", "/usr/bin/true"),
        ("ALERT_CMD", ALERT),
    ]));
    let errors = errors_for(&results, "production");
    for expected in [
        BACKUP_RECIPIENT_UNSET_WARNING,
        BACKUP_OFFSITE_PAIR_WARNING,
        BACKUP_ALERT_CMD_WARNING,
    ] {
        assert!(
            errors.iter().any(|error| error.as_str() == expected),
            "missing: {expected}, errors={errors:?}"
        );
    }
    for error in errors {
        assert!(!error.contains(ALERT), "設定値が漏洩: {error}");
        assert!(!error.contains("/usr/bin/true"), "設定値が漏洩: {error}");
    }

    // OFFSITE_COPY_CMD に実行不可パスを設定した場合も、ALERT_CMD と同じ
    // is_executable_file 判定で固定文言警告する（backup-rotate.sh の fail-closed と同契約）。
    const NON_EXEC: &str = "/no/such/offsitecopy-for-doctor-test";
    let offsite_results = check_all_with(lookup_from(&[
        ("OFFSITE_COPY_CMD", NON_EXEC),
        ("OFFSITE_DEST", "/var/backups/offsite"),
    ]));
    let offsite_errors = errors_for(&offsite_results, "production");
    assert!(
        offsite_errors
            .iter()
            .any(|error| error.as_str() == BACKUP_OFFSITE_EXECUTABLE_WARNING),
        "missing: {BACKUP_OFFSITE_EXECUTABLE_WARNING}, errors={offsite_errors:?}"
    );
    for error in offsite_errors {
        assert!(!error.contains(NON_EXEC), "設定値が漏洩: {error}");
    }
}

#[test]
fn production_backup_whitespace_only_values_warn_without_disclosing_values() {
    // backup-rotate.sh は `[[ -n "$var" ]]` / `-x "$alert_cmd"` で生値を判定するため、
    // 空白のみの値も「設定あり」として扱われ、実行不可なら警告になる（trim しない）。
    // 旧 trim 判定では警告されなかったケースの回帰防止。値はエコーしない。
    const WHITESPACE: &str = "   ";
    let results = check_all_with(lookup_from(&[
        ("OFFSITE_COPY_CMD", WHITESPACE),
        ("ALERT_CMD", WHITESPACE),
    ]));
    let errors = errors_for(&results, "production");
    // 空白のみの OFFSITE_COPY_CMD は設定あり、OFFSITE_DEST 未設定との不整合で警告。
    let pair = errors
        .iter()
        .find(|error| error.as_str() == BACKUP_OFFSITE_PAIR_WARNING)
        .unwrap_or_else(|| panic!("OFFSITE 不整合の警告が必要: {errors:?}"));
    assert!(!pair.contains(WHITESPACE), "設定値が漏洩: {pair}");
    // 空白のみの ALERT_CMD は生値のまま -x 判定され、実行不可で警告。
    let alert = errors
        .iter()
        .find(|error| error.as_str() == BACKUP_ALERT_CMD_WARNING)
        .unwrap_or_else(|| panic!("ALERT_CMD 実行不可の警告が必要: {errors:?}"));
    assert!(!alert.contains(WHITESPACE), "設定値が漏洩: {alert}");
}

#[test]
fn age_policy_tz_unset_warns_without_disclosing_values() {
    // TZ 未設定は UTC フォールバックとなるため固定文言で警告する。
    let results = check_all_with(lookup_from(&[]));
    let errors = errors_for(&results, "age_policy");
    assert_eq!(errors.len(), 1, "errors={errors:?}");
    assert_eq!(errors[0], TZ_UNSET_WARNING);

    // 対象地域を設定したまま TZ が UTC なら不整合も警告する（値はエコーしない）。
    let results = check_all_with(lookup_from(&[
        ("AGE_TARGET_REGIONS", "JP"),
        ("TZ", "Etc/UTC"),
    ]));
    let errors = errors_for(&results, "age_policy");
    assert!(
        errors
            .iter()
            .any(|error| error.as_str() == TZ_REGION_MISMATCH_WARNING),
        "errors={errors:?}"
    );
    for error in errors {
        assert!(!error.contains("JP"), "設定値が漏洩: {error}");
        assert!(!error.contains("Etc/UTC"), "設定値が漏洩: {error}");
    }

    // 共有関数の符号規約（Asia/Tokyo = +9, Etc/GMT-9 = +9, Etc/GMT+5 = -5）。
    assert_eq!(policy_utc_offset_hours(Some("Asia/Tokyo")), Some(9));
    assert_eq!(policy_utc_offset_hours(Some("Etc/GMT-9")), Some(9));
    assert_eq!(policy_utc_offset_hours(Some("Etc/GMT+5")), Some(-5));
    // 範囲外（±25）と数値なしの Etc/GMT は None（→ doctor は 0 として警告条件を維持）。
    // run() と doctor が同じ Option を共有するため境界で判定が分岐しない。
    for tz in ["Etc/GMT-25", "Etc/GMT+25", "Etc/GMT"] {
        assert_eq!(policy_utc_offset_hours(Some(tz)), None, "tz={tz}");
        let results = check_all_with(lookup_from(&[("AGE_TARGET_REGIONS", "JP"), ("TZ", tz)]));
        let errors = errors_for(&results, "age_policy");
        assert!(
            errors
                .iter()
                .any(|error| error.as_str() == TZ_REGION_MISMATCH_WARNING),
            "tz={tz}, errors={errors:?}"
        );
    }
}

#[test]
fn complete_backup_and_tz_configuration_adds_no_new_warnings() {
    // 実行可能なパスはテストバイナリ自身を使い、ファイル生成なしで -x 判定を通す。
    let executable = std::env::current_exe()
        .expect("test binary path")
        .to_string_lossy()
        .into_owned();
    let mut pairs: Vec<(&str, &str)> = oidc_complete_pairs("https://issuer.example.jp");
    pairs.extend([
        ("PINATA_JWT", "real-production-jwt"),
        (
            "AUDIT_EXPECT_ROOT",
            "deadbeefcafebabe0123456789abcdefdeadbeefcafebabe0123456789abcdef",
        ),
        ("ALLOWED_ORIGINS", "https://example.jp"),
        ("OIDC_REQUIRED_ACR", "urn:example:acr"),
        ("OIDC_REQUIRED_AMR", "pwd,mfa"),
        ("BACKUP_GPG_RECIPIENT", "backup@example.jp"),
        ("OFFSITE_COPY_CMD", executable.as_str()),
        ("OFFSITE_DEST", "/var/backups/offsite"),
        ("ALERT_CMD", executable.as_str()),
        ("TZ", "Asia/Tokyo"),
        ("AGE_TARGET_REGIONS", "JP"),
        // 本番相当では DATABASE_URL も必須。絶対パスを明示して空期待を維持する。
        ("DATABASE_URL", "file:/var/lib/openillustration/local.db"),
    ]);
    let results = check_all_with(lookup_from(&pairs));
    assert!(
        errors_for(&results, "production").is_empty(),
        "production={:?}",
        errors_for(&results, "production")
    );
    assert!(
        errors_for(&results, "age_policy").is_empty(),
        "age_policy={:?}",
        errors_for(&results, "age_policy")
    );
}
