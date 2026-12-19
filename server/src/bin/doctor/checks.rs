use server::{
    CLOCK_SKEW_MAX_SECS, CLOCK_SKEW_MIN_SECS, DEFAULT_CLOCK_SKEW_SECS, MAX_AUTH_AGE_MAX_SECS,
    MODERATION_OPERATORS_NON_UTF8_WARNING, database_token_from_env_value, env_value_for_use,
    graceful_drain_timeout, ipfs_gateways, ipfs_max_attempts, ipfs_timeout, jwt_keys_from_env,
    max_concurrent_requests, mock_auth_with_production_config_error, moderation_finalize_interval,
    oidc_http_timeout, policy_utc_offset_hours, production_allowed_origins_error,
    production_audit_expect_root_error, production_config_errors, rate_limit_per_min,
    receiving_xpub_startup_error, request_timeout_secs_from_env, resolve_bind_addr,
    validate_jwt_secret, validate_oidc_config_with,
};

// --- 新規診断の固定文言（値は一切エコーしない） ------------------------------

/// 本番のバックアップ必須設定が欠落している場合の固定警告。
pub(crate) const BACKUP_RECIPIENT_UNSET_WARNING: &str =
    "BACKUP_GPG_RECIPIENT is not set; encrypted backups are required in production";
pub(crate) const BACKUP_OFFSITE_PAIR_WARNING: &str =
    "OFFSITE_COPY_CMD and OFFSITE_DEST must be set together";
pub(crate) const BACKUP_ALERT_CMD_WARNING: &str = "ALERT_CMD is set but not executable";
pub(crate) const BACKUP_OFFSITE_EXECUTABLE_WARNING: &str =
    "OFFSITE_COPY_CMD is set but not executable";

/// 年齢判定の基準日（TZ）に関する固定警告。
pub(crate) const TZ_UNSET_WARNING: &str =
    "TZ is not set; age baseline date falls back to UTC (set it to match AGE_TARGET_REGIONS)";
pub(crate) const TZ_REGION_MISMATCH_WARNING: &str =
    "AGE_TARGET_REGIONS is configured but TZ does not provide a matching local baseline date";

/// パスが実行可能なファイルかを判定する（`backup-rotate.sh` の `-x` と同趣旨）。
/// 判定結果だけを返し、入力パスは結果へ含めない。
fn is_executable_file(path: &str) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 明示設定必須なのに必須設定値が未充足で年齢検証が拒否される設定への固定警告（値はエコーしない）。
pub(crate) const AGE_POLICY_UNSATISFIED_WARNING: &str =
    "AGE_REQUIRE_EXPLICIT_CONFIGURATION is set but required age policy values are unsatisfied";

/// 真偽値フラグを共通 `bool_env_state` / `bool_env_result` で解釈する
/// （受理値の基準は従来どおり `common::age::parse_bool_env`）。
/// 不正値は入力値をエコーせず、安全側の `default` へ倒した上で固定文言の警告を返す
/// （doctor は診断専用なので起動拒否の代わりに既存カテゴリ内で警告する）。
fn bool_flag_with_warning<F>(lookup: &F, name: &str, default: bool) -> (bool, Option<String>)
where
    F: Fn(&str) -> Result<String, std::env::VarError>,
{
    // 真偽値の分類・既定値適用・不正判定は共通ヘルパへ委譲する。
    // 非 UTF-8 は生バイトを保持せず Invalid として既存の不正値警告へマージする。
    let state = match lookup(name) {
        Err(std::env::VarError::NotPresent) => common::env::EnvValue::Missing,
        Err(std::env::VarError::NotUnicode(_)) => common::env::EnvValue::NonUtf8,
        Ok(value) => common::env::EnvValue::Utf8(value),
    };
    let (flag, invalid_message) =
        common::env::bool_env_result(common::env::bool_env_state(state), default, true);
    // doctor は診断専用なので、既存の固定文言（既定値を含む）を維持したまま警告を返す。
    let warning = invalid_message
        .map(|_| format!("{name} has an invalid boolean value; using {default} (fail-closed)"));
    (flag, warning)
}

/// 検査結果を (項目, 問題) の形で集める。
/// 環境変数は `lookup` 経由でのみ読み、テストではプロセス環境を汚さず差し替えられる。
/// 秘密情報の値は結果に含めない。
pub(crate) fn check_all_with<F>(lookup: F) -> Vec<(&'static str, Vec<String>)>
where
    F: Fn(&str) -> Result<String, std::env::VarError>,
{
    let mut results = Vec::new();

    let (allow_mock_auth, mock_auth_bool_warning) =
        bool_flag_with_warning(&lookup, "ALLOW_MOCK_AUTH", false);
    // OIDC の判定は共通バリデータへ集約する。doctor には非秘密の結果だけが渡され、
    // OidcState / client_secret を渡す必要はない（R1 の重要制約）。
    let validation = validate_oidc_config_with(&lookup);

    // 本番必須設定は既存の fail-closed 判定へ委譲する（再実装しない）。
    // required_present は必須 7 変数の存在と trim 後非空を反映するため、
    // 空文字の必須値も「未設定」と同じく警告対象になる。値は結果へ含めない。
    // PINATA_JWT は classify で EnvValue へ変換して共通判定へ渡す。
    // 非 UTF-8 は NonUtf8 として区別され、run() と同じ固定文言を警告する（値は非エコー）。
    let mut production: Vec<String> = production_config_errors(
        allow_mock_auth,
        validation.required_present,
        common::env::classify(lookup("PINATA_JWT")),
    )
    .into_iter()
    .map(str::to_string)
    .collect();

    // バックアップ設定の整合を production カテゴリ内へ追加する（check 数は据え置き）。
    // 本番相当（mock 無効）のみを診断し、backup-rotate.sh の fail-closed と同じ条件を
    // 警告化する。4 変数とも AUDIT_EXPECT_ROOT と同じく生値の非空判定（trim しない）で
    // `[[ -n "$var" ]]` と一致させる。ALERT_CMD は実行ファイルのパスなので生値のまま
    // `-x "$alert_cmd"` 相当を調べ、値は出力しない。
    if !allow_mock_auth {
        // REQUEST_TIMEOUT_SECS も run() と同じ範囲で診断する（check23 維持）。
        let timeout_env = common::env::classify(lookup("REQUEST_TIMEOUT_SECS"));
        let (timeout_input, timeout_warning) =
            server::numeric_env_value("REQUEST_TIMEOUT_SECS", &timeout_env);
        if let Some(warning) = timeout_warning {
            production.push(warning);
        } else if let Some(value) = timeout_input
            && request_timeout_secs_from_env(common::env::EnvValue::Utf8(value.to_string()))
                != value.parse::<u64>().unwrap_or(0)
        {
            production.push(
                "REQUEST_TIMEOUT_SECS is invalid or outside 1..=300; using default".to_string(),
            );
        }
        // BIND_ADDR / PORT は run() と同じ resolve_bind_addr で検証する（check23 維持）。
        if let Err(warning) = resolve_bind_addr(
            common::env::classify(lookup("BIND_ADDR")),
            common::env::classify(lookup("PORT")),
        ) {
            production.push(warning.to_string());
        }
        // DATABASE_URL の必須化もサーバー起動判定と同じ共通判定で診断する。
        // results.push は増やさず production カテゴリ内へマージする（check23 維持）。
        // 非 UTF-8 は classify が NonUtf8 へ変換し、固定文言のみを警告する（値は非エコー）。
        if let Some(message) = server::production_database_url_error(
            allow_mock_auth,
            common::env::classify(lookup("DATABASE_URL")),
        ) {
            production.push(message.to_string());
        }
        let recipient_set = lookup("BACKUP_GPG_RECIPIENT")
            .ok()
            .map(|value| !value.is_empty())
            .unwrap_or(false);
        let copy_set = lookup("OFFSITE_COPY_CMD")
            .ok()
            .map(|value| !value.is_empty())
            .unwrap_or(false);
        let dest_set = lookup("OFFSITE_DEST")
            .ok()
            .map(|value| !value.is_empty())
            .unwrap_or(false);
        if !recipient_set {
            production.push(BACKUP_RECIPIENT_UNSET_WARNING.to_string());
        }
        if copy_set != dest_set {
            production.push(BACKUP_OFFSITE_PAIR_WARNING.to_string());
        }
        // OFFSITE_COPY_CMD にも ALERT_CMD と同じ is_executable_file 判定を適用する。
        // backup-rotate.sh の `[[ -n "$offsitecopy" && ! -x "$offsitecopy" ]]`（fail-closed）
        // と契約を揃え、実行不可パスを固定文言警告化する（値はエコーしない、check23 維持）。
        if let Ok(copy_cmd) = lookup("OFFSITE_COPY_CMD")
            && !copy_cmd.is_empty()
            && !is_executable_file(copy_cmd.as_str())
        {
            production.push(BACKUP_OFFSITE_EXECUTABLE_WARNING.to_string());
        }
        if let Ok(alert) = lookup("ALERT_CMD")
            && !alert.is_empty()
            && !is_executable_file(alert.as_str())
        {
            production.push(BACKUP_ALERT_CMD_WARNING.to_string());
        }
    }
    // JWT / IPFS / 決済の非 UTF-8 は run() と同じ env_value_for_use で分類し、
    // 固定文言の警告へ倒す（生バイトは保持しない）。check23 を維持するため
    // 新規カテゴリは作らず production 内へマージする。
    for name in [
        "JWT_RSA_PRIVATE_KEY_PEM",
        "JWT_SECRET",
        "JWT_RSA_VERIFICATION_KEYS",
        "IPFS_GATEWAYS",
        "IPFS_TIMEOUT_SECS",
        "IPFS_MAX_ATTEMPTS",
        "PAYMENT_RECEIVING_ADDRESS",
        "PAYMENT_RECEIVING_XPUB",
        "PAYMENT_RECEIVING_XPRV",
    ] {
        let value = common::env::classify(lookup(name));
        if let Some(warning) = env_value_for_use(name, &value).1 {
            production.push(warning);
        }
    }
    // 決済 HD 派生の起動時 fail-closed（旧 PAYMENT_RECEIVING_XPRV の設定・xprv 注入・
    // 不正な xpub）を run() と同じ共有判定で警告化する。値は出力せず、check23 は維持する。
    if let Some(error) = receiving_xpub_startup_error(
        &common::env::classify(lookup("PAYMENT_RECEIVING_XPUB")),
        &common::env::classify(lookup("PAYMENT_RECEIVING_XPRV")),
    ) {
        production.push(error.to_string());
    }
    // DATABASE_TOKEN の非 UTF-8 は run() と同じ database_token_from_env_value の判定で
    // 固定文言の警告へ倒す（値・生バイトはエコーしない）。run() は mock 有効時も
    // 起動拒否するため、production カテゴリ内で常に診断する（check23 維持）。
    // 旧挙動では起動拒否なのに doctor が 23 check OK を返す false pass だった。
    if let Err(error) =
        database_token_from_env_value(common::env::classify(lookup("DATABASE_TOKEN")))
    {
        production.push(error.to_string());
    }
    // MODERATION_OPERATOR_HASHES は run() と同じ read_env 分類を doctor 側でも
    // classify で再現し、非 UTF-8 を固定文言警告のうえ未設定扱い（fail-closed）として
    // 診断する。これで BAN/UNBAN/UNPIN が全拒否になる設定ミスを --strict で検出できる。
    // 生バイトはエコーせず、results.push を増やさず production 内へマージする。
    if matches!(
        common::env::classify(lookup("MODERATION_OPERATOR_HASHES")),
        common::env::EnvValue::NonUtf8
    ) {
        production.push(MODERATION_OPERATORS_NON_UTF8_WARNING.to_string());
    }
    // LOG_FORMAT: 未設定 / json / text（大小文字不問）のみ受理。タイポ・非 UTF-8 は
    // run() と同じ共有判定で固定文言警告のうえテキスト形式へフォールバックする。
    // 値・生バイトはエコーせず、results.push を増やさず production 内へマージする（check23 維持）。
    if server::log_format_state(common::env::classify(lookup("LOG_FORMAT")))
        == server::LogFormatState::Invalid
    {
        production.push(server::LOG_FORMAT_INVALID_WARNING.to_string());
    }
    results.push(("production", production));

    // モック認証と本番相当の設定の併用は危険（モック認証で本番データが触れる）。
    // 判定は run() の起動ゲートと同じ共有ヘルパへ集約する（単一情報源）。
    // カテゴリ数・固定文言は不変で、秘密値・オリジンは一切出力しない。
    let mock_auth_errors: Vec<String> =
        mock_auth_with_production_config_error(allow_mock_auth, &lookup)
            .into_iter()
            .map(str::to_string)
            .collect();
    results.push(("mock_auth_with_production_config", mock_auth_errors));

    // モック認証が有効なこと自体は開発環境では正しいが、本番設定としては不適切。
    // production_config_errors は allow_mock_auth で早期 return するため、
    // ALLOW_MOCK_AUTH=1 単独だと本番チェックが全スキップされてしまう。
    // ここで明示的に問題として計上し、--strict では exit 1 とする（既定は警告のみ）。
    let mut mock_auth_enabled_errors = if allow_mock_auth {
        vec![
            "ALLOW_MOCK_AUTH is enabled; acceptable for development but inappropriate for production"
                .to_string(),
        ]
    } else {
        Vec::new()
    };
    // 不正値は有効化せず、この既存カテゴリ内で固定文言の警告として計上する。
    if let Some(warning) = mock_auth_bool_warning {
        mock_auth_enabled_errors.push(warning);
    }
    results.push(("mock_auth_enabled", mock_auth_enabled_errors));

    // JWT: HS256 は 32 バイト以上、RS256 は PEM と検証キーの整合を検査する。
    // 値の取り出しは run() と同じ env_value_for_use を使う（非 UTF-8 は production で警告済み）。
    let jwt_pem_value = common::env::classify(lookup("JWT_RSA_PRIVATE_KEY_PEM"));
    let jwt_secret_value = common::env::classify(lookup("JWT_SECRET"));
    let verification_keys_value = common::env::classify(lookup("JWT_RSA_VERIFICATION_KEYS"));
    let (jwt_pem, _) = env_value_for_use("JWT_RSA_PRIVATE_KEY_PEM", &jwt_pem_value);
    let (jwt_secret, _) = env_value_for_use("JWT_SECRET", &jwt_secret_value);
    let (verification_keys, _) =
        env_value_for_use("JWT_RSA_VERIFICATION_KEYS", &verification_keys_value);
    let (require_kid, jwt_bool_warning) = bool_flag_with_warning(&lookup, "JWT_REQUIRE_KID", false);
    let mut jwt_errors = match jwt_keys_from_env(
        jwt_pem.map(str::to_string),
        jwt_secret.map(str::to_string),
        verification_keys,
        require_kid,
    ) {
        Ok(_) => Vec::new(),
        Err(error) => vec![error],
    };
    if let Some(warning) = jwt_bool_warning {
        jwt_errors.push(warning);
    }
    results.push(("jwt", jwt_errors));

    let mut secret_errors = Vec::new();
    // 同じ EnvValue 分類から取り出した値だけを検証する（非 UTF-8 は production で警告済み）。
    if let Some(secret) = jwt_secret
        && let Err(error) = validate_jwt_secret(secret)
    {
        secret_errors.push(error);
    }
    results.push(("jwt_secret", secret_errors));

    // IPFS: ゲートウェイは {cid} を含む http(s) URL テンプレートが必要。
    // ipfs_gateways() は不正値を除外して有効値だけ返すため、設定した非空エントリ数
    // との差を問題として計上する（値は出力しない）。未設定時は既定ゲートウェイを
    // 使うため加算しない。
    let gateways_value = common::env::classify(lookup("IPFS_GATEWAYS"));
    let (gateways_env, _) = env_value_for_use("IPFS_GATEWAYS", &gateways_value);
    let gateways = ipfs_gateways(gateways_env);
    let mut ipfs_errors = Vec::new();
    if let Some(value) = gateways_env {
        let configured = value
            .split(',')
            .filter(|entry| !entry.trim().is_empty())
            .count();
        let invalid = configured.saturating_sub(gateways.len());
        if invalid > 0 {
            ipfs_errors.push(format!(
                "IPFS_GATEWAYS contains {invalid} invalid entry(ies); using only the valid ones"
            ));
        }
    }
    if gateways.is_empty() {
        ipfs_errors.push("no valid IPFS gateway configured".to_string());
    }
    results.push(("ipfs_gateways", ipfs_errors));

    // 各パーサは不正値・範囲外を既定へフォールバックするため、
    // 「正規化後の値が 0」といった判定は決して発火しない（死コード）。
    // rate_limit と同じ方式で「生のパース値」と「正規化後の値」を比較し、
    // フォールバックが発生した場合のみ警告する。設定値自体は出力しない。
    let mut timeout_errors = Vec::new();
    let ipfs_timeout_value = common::env::classify(lookup("IPFS_TIMEOUT_SECS"));
    let (timeout_value, _) = env_value_for_use("IPFS_TIMEOUT_SECS", &ipfs_timeout_value);
    if let Some(value) = timeout_value
        && ipfs_timeout(Some(value)).as_secs() != value.parse::<u64>().unwrap_or(0)
    {
        timeout_errors
            .push("IPFS_TIMEOUT_SECS is invalid or outside 1..=300; using default".to_string());
    }
    results.push(("ipfs_timeout", timeout_errors));

    let mut attempts_errors = Vec::new();
    let ipfs_attempts_value = common::env::classify(lookup("IPFS_MAX_ATTEMPTS"));
    let (attempts_value, _) = env_value_for_use("IPFS_MAX_ATTEMPTS", &ipfs_attempts_value);
    if let Some(value) = attempts_value
        && ipfs_max_attempts(Some(value)) != value.parse::<usize>().unwrap_or(0)
    {
        attempts_errors
            .push("IPFS_MAX_ATTEMPTS is invalid or outside 1..=5; using default".to_string());
    }
    results.push(("ipfs_max_attempts", attempts_errors));

    let mut oidc_timeout_errors = Vec::new();
    let oidc_timeout_env = common::env::classify(lookup("OIDC_HTTP_TIMEOUT_SECS"));
    let (oidc_timeout_input, oidc_timeout_warning) =
        server::numeric_env_value("OIDC_HTTP_TIMEOUT_SECS", &oidc_timeout_env);
    if let Some(warning) = oidc_timeout_warning {
        oidc_timeout_errors.push(warning);
    } else if let Some(value) = oidc_timeout_input
        && oidc_http_timeout(Some(value)).as_secs() != value.parse::<u64>().unwrap_or(0)
    {
        oidc_timeout_errors
            .push("OIDC_HTTP_TIMEOUT_SECS is invalid or outside 1..=60; using default".to_string());
    }
    results.push(("oidc_http_timeout", oidc_timeout_errors));

    // GRACEFUL_DRAIN_TIMEOUT_SECS: lib.rs::graceful_drain_timeout と同一範囲
    // （1..=300・既定30秒）。不正値・範囲外は既定へフォールバックするため、
    // 「生のパース値」と「正規化後の値」を比較して警告する。値は出力しない。
    const DRAIN_WARNING: &str =
        "GRACEFUL_DRAIN_TIMEOUT_SECS is invalid or outside 1..=300; using default";
    let mut drain_timeout_errors = Vec::new();
    let drain_env = common::env::classify(lookup("GRACEFUL_DRAIN_TIMEOUT_SECS"));
    let (drain_input, drain_warning) =
        server::numeric_env_value("GRACEFUL_DRAIN_TIMEOUT_SECS", &drain_env);
    if let Some(warning) = drain_warning {
        drain_timeout_errors.push(warning);
    } else if let Some(value) = drain_input
        && graceful_drain_timeout(Some(value)).as_secs() != value.parse::<u64>().unwrap_or(0)
    {
        drain_timeout_errors.push(DRAIN_WARNING.to_string());
    }
    results.push(("graceful_drain_timeout", drain_timeout_errors));

    // MODERATION_FINALIZE_INTERVAL_SECS: lib.rs::moderation_finalize_interval と
    // 同一範囲（30..=3600・既定300秒）。上記と同じ方式でフォールバックを検出し、
    // 設定値は出力しない。
    const FINALIZE_WARNING: &str =
        "MODERATION_FINALIZE_INTERVAL_SECS is invalid or outside 30..=3600; using default";
    let mut finalize_interval_errors = Vec::new();
    let finalize_env = common::env::classify(lookup("MODERATION_FINALIZE_INTERVAL_SECS"));
    let (finalize_input, finalize_warning) =
        server::numeric_env_value("MODERATION_FINALIZE_INTERVAL_SECS", &finalize_env);
    if let Some(warning) = finalize_warning {
        finalize_interval_errors.push(warning);
    } else if let Some(value) = finalize_input
        && moderation_finalize_interval(Some(value)).as_secs() != value.parse::<u64>().unwrap_or(0)
    {
        finalize_interval_errors.push(FINALIZE_WARNING.to_string());
    }
    results.push(("moderation_finalize_interval", finalize_interval_errors));

    // OIDC_CLOCK_SKEW_SECS: 共通バリデータが範囲外・不正値を既定 60 へ
    // フォールバックさせるため、実効値と生のパース値が異なれば警告する。
    // 値は出力せず、範囲内かどうかのみを診断する。
    let oidc_clock_skew_errors = match lookup("OIDC_CLOCK_SKEW_SECS").ok() {
        None => Vec::new(),
        Some(value) if value.parse::<u64>().ok() == Some(validation.clock_skew_secs) => Vec::new(),
        Some(_) => vec![format!(
            "OIDC_CLOCK_SKEW_SECS is outside {CLOCK_SKEW_MIN_SECS}..={CLOCK_SKEW_MAX_SECS}; using default {DEFAULT_CLOCK_SKEW_SECS} seconds"
        )],
    };
    results.push(("oidc_clock_skew", oidc_clock_skew_errors));

    // OIDC エンドポイント URL: https 必須。ALLOW_MOCK_AUTH 有効時だけ
    // localhost 系の http を許容する（共通バリデータの判定を共有する）。
    // 必須 7 変数が揃っているときに 5 エンドポイントを検証し、1 件でも不正なら
    // 固定文言で警告する。設定値は一切エコーしない。
    const OIDC_ENDPOINT_URL_WARNING: &str = "OIDC endpoints must be https (http is allowed only for localhost when ALLOW_MOCK_AUTH is enabled)";
    // 非 UTF-8 の必須値は共通バリデータが固定文言のハードエラーへ変換するため、
    // 同じカテゴリ内へマージする（results.push の数は据え置き、生バイトは出さない）。
    const OIDC_NON_UTF8_WARNING: &str = "OIDC configuration values must be valid UTF-8";
    // 必須値の trim 後空文字は from_env_with が起動拒否するハードエラーなので、
    // 共通バリデータと同じ固定文言をこのカテゴリへも警告化する（--strict の fail-open 解消）。
    // 未登録・未設定時は hard_errors に積まれないため従来どおり警告なし。値はエコーしない。
    const OIDC_EMPTY_VALUE_WARNING: &str = "OIDC configuration values must not be empty";
    let mut oidc_endpoint_urls_errors = Vec::new();
    if validation.hard_errors.contains(&OIDC_ENDPOINT_URL_WARNING) {
        oidc_endpoint_urls_errors.push(OIDC_ENDPOINT_URL_WARNING.to_string());
    }
    if validation.hard_errors.contains(&OIDC_NON_UTF8_WARNING) {
        oidc_endpoint_urls_errors.push(OIDC_NON_UTF8_WARNING.to_string());
    }
    if validation.hard_errors.contains(&OIDC_EMPTY_VALUE_WARNING) {
        oidc_endpoint_urls_errors.push(OIDC_EMPTY_VALUE_WARNING.to_string());
    }
    results.push(("oidc_endpoint_urls", oidc_endpoint_urls_errors));

    // OIDC_MAX_AUTH_AGE_SECS: 共通バリデータが 0 / 負 / 非数値 / オーバーフロー /
    // 上限超過を起動拒否相当のハードエラーとして返すため、その固定文言を警告化する。
    // 設定値は出力しない（上限値は定数なので警告文に示してよい）。
    // 必須 7 変数が揃っていれば mock 有効時も警告する。7 変数未揃いなら from_env_with は
    // Ok(None) を返して max_auth_age を見ないため、mock 有効時は警告しない
    // （本番相当では従来どおり警告する）。
    const MAX_AGE_GREATER: &str = "OIDC_MAX_AUTH_AGE_SECS must be greater than 0";
    const MAX_AGE_POSITIVE: &str = "OIDC_MAX_AUTH_AGE_SECS must be a positive integer";
    // 上限超過文言は oidc.rs の固定文言と完全一致させる（値はエコーしない）。
    let max_age_too_large =
        format!("OIDC_MAX_AUTH_AGE_SECS must not exceed {MAX_AUTH_AGE_MAX_SECS} seconds (30 days)");
    let oidc_max_auth_age_errors = if allow_mock_auth && !validation.required_present {
        Vec::new()
    } else {
        validation
            .hard_errors
            .iter()
            .filter(|error| {
                **error == MAX_AGE_GREATER
                    || **error == MAX_AGE_POSITIVE
                    || **error == max_age_too_large.as_str()
            })
            .map(|error| (*error).to_string())
            .collect()
    };
    results.push(("oidc_max_auth_age", oidc_max_auth_age_errors));

    // OIDC_COOKIE_SECURE: 共通バリデータの実効値（既定は Secure 付与 / fail-closed）。
    // mock 無効構成で偽値（0 / false）が設定されているなら警告する。値はエコーしない。
    let (_, cookie_bool_warning) = bool_flag_with_warning(&lookup, "OIDC_COOKIE_SECURE", true);
    let mut oidc_cookie_secure_errors = if !allow_mock_auth && !validation.cookie_secure {
        vec![
            "OIDC_COOKIE_SECURE is disabled; refresh and OIDC state cookies will lack the Secure attribute"
                .to_string(),
        ]
    } else {
        Vec::new()
    };
    if let Some(warning) = cookie_bool_warning {
        oidc_cookie_secure_errors.push(warning);
    }
    results.push(("oidc_cookie_secure", oidc_cookie_secure_errors));

    // OIDC_REQUIRED_ACR / OIDC_REQUIRED_AMR: mock 無効時に未設定（または空要素
    // のみ）だと保証レベル（認証コンテキスト／認証方法）が一切強制されないため
    // 警告する。有効要素の有無は共通バリデータの acr_amr_present を使う。値は出力しない。
    let mut oidc_required_assurance_errors = Vec::new();
    if !allow_mock_auth {
        if !validation.acr_amr_present.0 {
            oidc_required_assurance_errors.push(
                "OIDC_REQUIRED_ACR is not set; no required authentication context class is enforced"
                    .to_string(),
            );
        }
        if !validation.acr_amr_present.1 {
            oidc_required_assurance_errors.push(
                "OIDC_REQUIRED_AMR is not set; no required authentication method is enforced"
                    .to_string(),
            );
        }
    }
    results.push(("oidc_required_assurance", oidc_required_assurance_errors));

    // 年齢ポリシー: 不正値は AgePolicy::from_env_with がエラーを返す。
    // プロセス環境を触らず lookup を渡すことで、CLI と同じ分岐をテストできる。
    let mut age_errors = Vec::new();
    // AgePolicy は std::env::var と同じ Result 契約のため、lookup をそのまま渡す。
    // 非 UTF-8 は Invalid として固定文言の警告へ変換され、生バイトはエコーしない。
    match common::age::AgePolicy::from_env_with(&lookup) {
        Ok(policy) => {
            // 手動フラグは廃止され、必須設定値の充足結果からゲートを判定する。
            // 明示設定必須なのに未充足なら年齢検証は fail closed（403）となるため警告する。
            if policy.require_explicit_configuration && !policy.configuration_satisfied() {
                age_errors.push(AGE_POLICY_UNSATISFIED_WARNING.to_string());
            }
        }
        Err(error) => age_errors.push(error),
    }

    // 年齢判定の基準日（TZ）診断を age_policy カテゴリ内へ追加する（check 数は据え置き）。
    // 未設定は UTC フォールバックとなり、対象地域のローカル日付と境界がずれ得る。
    // いずれも固定文言の警告のみで、既定は終了コードへ影響しない（--strict 時のみ失敗）。
    // read_env ベースの run() と同じ分類を経由する（非 UTF-8 は生バイトを保持せず、
    // 固定文言の未設定警告へ倒す。UTC フォールバック判定も run() と一致する）。
    let tz_value = common::env::classify(lookup("TZ"));
    let tz_raw = match tz_value {
        common::env::EnvValue::Utf8(value) => Some(value),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
    };
    let tz_present = tz_raw
        .as_deref()
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    if !tz_present {
        age_errors.push(TZ_UNSET_WARNING.to_string());
    }
    let regions_raw = lookup("AGE_TARGET_REGIONS").ok();
    let regions: Vec<&str> = regions_raw
        .as_deref()
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .collect()
        })
        .unwrap_or_default();
    // run() と同じ共有関数を使う。未解決・範囲外は None なので UTC（0）へ倒し、
    // 既存の警告条件を維持する（Etc/GMT±25 等の境界差分を解消）。
    let offset_hours = policy_utc_offset_hours(tz_raw.as_deref()).unwrap_or(0);
    let jp_targeted = regions
        .iter()
        .any(|region| region.eq_ignore_ascii_case("JP"));
    if !regions.is_empty() && (offset_hours == 0 || (jp_targeted && offset_hours != 9)) {
        age_errors.push(TZ_REGION_MISMATCH_WARNING.to_string());
    }
    results.push(("age_policy", age_errors));

    // レート制限: 既定値へフォールバックしていても警告する。
    // 非 UTF-8 は run() と同じ read_env/classify 分類で固定文言警告へ倒す（値はエコーしない）。
    let mut rate_errors = Vec::new();
    let rate_limit_env = common::env::classify(lookup("RATE_LIMIT_PER_MIN"));
    let (rate_limit_input, rate_limit_warning) =
        server::numeric_env_value("RATE_LIMIT_PER_MIN", &rate_limit_env);
    if let Some(warning) = rate_limit_warning {
        rate_errors.push(warning);
    } else if let Some(value) = rate_limit_input
        && rate_limit_per_min(Some(value)) != value.parse::<u32>().unwrap_or(0)
    {
        rate_errors.push("RATE_LIMIT_PER_MIN is outside 1..=600; using default".to_string());
    }
    let concurrency_env = common::env::classify(lookup("MAX_CONCURRENT_REQUESTS"));
    let (concurrency_input, concurrency_warning) =
        server::numeric_env_value("MAX_CONCURRENT_REQUESTS", &concurrency_env);
    if let Some(warning) = concurrency_warning {
        rate_errors.push(warning);
    } else if let Some(value) = concurrency_input
        && max_concurrent_requests(Some(value)) != value.parse::<usize>().unwrap_or(0)
    {
        rate_errors.push("MAX_CONCURRENT_REQUESTS is outside 1..=256; using default".to_string());
    }
    results.push(("rate_limit", rate_errors));

    // IPv6-only が既定（SEC-01）。ALLOW_IPV4_LOCALHOST が真なら IPv4 loopback を
    // 許可するため本番では不適切。値（1/true）は出力せず有無のみ警告する。
    let (allow_ipv4_localhost, ipv4_bool_warning) =
        bool_flag_with_warning(&lookup, "ALLOW_IPV4_LOCALHOST", false);
    let mut ipv4_localhost_errors = if allow_ipv4_localhost {
        vec![
            "ALLOW_IPV4_LOCALHOST is enabled; production should stay IPv6-only (SEC-01)"
                .to_string(),
        ]
    } else {
        Vec::new()
    };
    if let Some(warning) = ipv4_bool_warning {
        ipv4_localhost_errors.push(warning);
    }
    results.push(("ipv4_localhost", ipv4_localhost_errors));

    // TRUSTED_PROXY_CIDRS は X-Forwarded-For（XFF）を信頼する設定。設定自体は
    // 正当だが本番では意図確認が必要。CIDR 等の設定値は出力せず有無のみ警告する。
    let trusted_proxy_errors = match common::env::classify(lookup("TRUSTED_PROXY_CIDRS")) {
        common::env::EnvValue::Utf8(_) => vec![
            "TRUSTED_PROXY_CIDRS is configured; X-Forwarded-For (XFF) is trusted, confirm this is intentional in production"
                .to_string(),
        ],
        // 非 UTF-8 は run()/network.rs と同じく fail-closed で空範囲へ倒るため、
        // doctor --strict でも設定ミスとして検出する（値・生バイトはエコーしない）。
        common::env::EnvValue::NonUtf8 => vec![
            "TRUSTED_PROXY_CIDRS is not valid UTF-8; ignoring all ranges (fail-closed)".to_string(),
        ],
        common::env::EnvValue::Missing => Vec::new(),
    };
    results.push(("trusted_proxy", trusted_proxy_errors));

    // EXPOSE_INTERNAL_ERRORS: 有効時（1 / true, 大小文字不問）は内部エラーの詳細が
    // クライアントへ露出するため警告する。mock 有効時は開発環境として許容し、
    // 値（1/true）はエコーしない。
    let (expose_internal_errors, expose_bool_warning) =
        bool_flag_with_warning(&lookup, "EXPOSE_INTERNAL_ERRORS", false);
    let mut expose_internal_errors_errors = if !allow_mock_auth && expose_internal_errors {
        vec![
            "EXPOSE_INTERNAL_ERRORS is enabled; internal error details are exposed to clients"
                .to_string(),
        ]
    } else {
        Vec::new()
    };
    if let Some(warning) = expose_bool_warning {
        expose_internal_errors_errors.push(warning);
    }
    results.push(("expose_internal_errors", expose_internal_errors_errors));

    // ALLOWED_ORIGINS: 起動ゲートと同じ共有ヘルパ production_allowed_origins_error で判定する。
    // 本番相当（mock 無効）は https かつオリジンのみを受理する共通ヘルパ
    // is_production_https_origin を実パーサ allowed_origins() が使うため、
    // http / userinfo / path / query / loopback は空ベクタとなり警告対象になる。
    // オリジン値・生バイトは出力しない。既定は警告のみ（check23・文言・件数は不変）。
    const ALLOWED_ORIGINS_WARNING: &str = "ALLOWED_ORIGINS has no valid http(s) origin (unset, empty, or all entries invalid) while mock auth is disabled; all CORS origins are rejected";
    let allowed_origins_errors = if production_allowed_origins_error(
        allow_mock_auth,
        common::env::classify(lookup("ALLOWED_ORIGINS")),
    )
    .is_some()
    {
        vec![ALLOWED_ORIGINS_WARNING.to_string()]
    } else {
        Vec::new()
    };
    results.push(("allowed_origins", allowed_origins_errors));

    // AUDIT_EXPECT_ROOT: 本番相当（mock 無効）では別経路保存の Merkle root（hex）が必須。
    // 未設定・非 UTF-8・不正 hex（空白のみ・前後空白付きを含む）なら固定文言で警告する。
    // 値はエコーしない。backup-rotate.sh は未設定でも内部整合性チェックのみで動作する
    // 既存契約を維持し、doctor は既定で警告のみ（`--strict` のときだけ失敗）。
    // 判定は起動ゲートと同じ共有ヘルパ production_audit_expect_root_error へ委譲する。
    const AUDIT_EXPECT_ROOT_WARNING: &str =
        "AUDIT_EXPECT_ROOT is required in production (a hex Merkle root)";
    let audit_expect_root_errors = if production_audit_expect_root_error(
        allow_mock_auth,
        common::env::classify(lookup("AUDIT_EXPECT_ROOT")),
    )
    .is_some()
    {
        vec![AUDIT_EXPECT_ROOT_WARNING.to_string()]
    } else {
        Vec::new()
    };
    results.push(("audit_expect_root", audit_expect_root_errors));

    results
}
