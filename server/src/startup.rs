use libsql::Builder;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::warn;

use crate::*;

/// PID と starttime を1回の書き込みでロックファイルへ記録する。
pub(crate) fn write_instance_lock(file: &mut std::fs::File) -> anyhow::Result<()> {
    use std::io::Write;

    let pid = std::process::id();
    let contents = match read_proc_starttime(pid) {
        Some(starttime) => format!("{pid}\n{starttime}\n"),
        None => format!("{pid}\n"),
    };
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// 単一ライター用のロックファイルを原子的に取得する。
pub(crate) fn acquire_instance_lock(lock_path: &str) -> anyhow::Result<()> {
    use std::fs::OpenOptions;

    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)
    {
        Ok(mut file) => {
            if let Err(error) = write_instance_lock(&mut file) {
                // PID 不明のロックを残すと次回起動が fail-closed で拒否されるため、
                // 作成したファイルを片付けてから失敗を返す。
                drop(file);
                if let Err(cleanup_error) = std::fs::remove_file(lock_path) {
                    // 不完全ロックが残ると次回起動が fail-closed で拒否されるため、
                    // 回収 failure をログへ残す（元のエラーは維持する）。
                    tracing::warn!(
                        "failed to remove incomplete instance lock {}: {}",
                        lock_path,
                        cleanup_error
                    );
                }
                Err(error)
            } else {
                Ok(())
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            // 読取失敗は内容不明＝所有者確認不能なので、stale とみなさず起動を拒否する（fail-closed）。
            // エラー文言には lock_path と I/O 原因のみを含め、秘密情報は出さない。
            let contents = std::fs::read_to_string(lock_path).map_err(|error| {
                anyhow::anyhow!("failed to read instance lock (lock: {lock_path}): {error}")
            })?;
            let (stale_pid, stale_starttime) = parse_instance_lock(&contents);
            if stale_pid == 0 {
                // PID が読めない壊れ内容は所有者を識別できないため、stale 回収の対象にしない。
                anyhow::bail!(
                    "instance lock has no identifiable owner (lock: {lock_path}); refusing to treat as stale"
                );
            }
            if instance_lock_owner_alive(stale_pid, stale_starttime) {
                anyhow::bail!(
                    "another server instance appears to be running (lock: {lock_path}, pid: {stale_pid})"
                );
            }
            // TOCTOU 対策: stale と判定した直後に再読込し、最初に読んだ (PID, starttime)
            // と一致するときだけ削除する。再読込が失敗した場合も内容が変わった場合も
            // 削除せず失敗する（fail-closed）。
            let still_stale = match std::fs::read_to_string(lock_path) {
                Ok(current) => parse_instance_lock(&current) == (stale_pid, stale_starttime),
                Err(error) => {
                    anyhow::bail!("failed to re-read instance lock (lock: {lock_path}): {error}")
                }
            };
            if !still_stale {
                anyhow::bail!("instance lock changed while acquiring (lock: {lock_path}); retry");
            }
            std::fs::remove_file(lock_path)?;
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(lock_path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    anyhow::bail!(
                        "another server instance acquired the lock first (lock: {lock_path})"
                    );
                }
                Err(error) => return Err(error.into()),
            };
            write_instance_lock(&mut file)
        }
        Err(error) => Err(error.into()),
    }
}

/// `instance.lock` のエラー経路確実削除ガード。
///
/// ロック取得後に migration / FK 検査 / 設定検証などで `?` 早期 return しても、
/// Drop がロックファイルを削除する（成功経路は既存の明示削除を維持し、
/// `disarm()` で二重削除を避ける）。これにより設定エラーで起動失敗しても
/// 部分適用 DB/ロックが残らないことを保証する。
pub(crate) struct InstanceLockGuard {
    path: Option<String>,
}

impl InstanceLockGuard {
    fn new(path: String) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for InstanceLockGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path
            && let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                "Failed to remove instance lock file {} on error path: kind={:?}, error={}",
                path,
                error.kind(),
                error
            );
        }
    }
}

pub async fn run() -> anyhow::Result<()> {
    init_tracing();

    // BIND_ADDR / PORT は read_env で一度だけ読み、IpAddr / u16 へ fail-closed に
    // パースする。未設定は現行の `[::]:3000`、不正値・特権ポート・範囲外は
    // 固定文言で起動拒否（値はエコーしない）。DB 接触より前に確定させる。
    let bind_addr = resolve_bind_addr(
        common::env::read_env("BIND_ADDR"),
        common::env::read_env("PORT"),
    )
    .map_err(anyhow::Error::msg)?;

    let allow_mock_auth = bool_env_at_startup("ALLOW_MOCK_AUTH")?;
    // JPKI の信頼アンカー（ルート CA 証明書）は非秘密。未設定なら実証明書経路は
    // fail-closed で拒否し、設定済みだが解析できない場合は起動を拒否する。
    let jpki_trust_anchor = load_jpki_trust_anchor(&common::env::read_env("JPKI_TRUST_ANCHOR"))
        .map_err(anyhow::Error::msg)?
        .map(Arc::new);
    // EXPOSE_INTERNAL_ERRORS は起動時に一度だけ解釈し、以降は AppState の注入値だけを
    // 参照する（per-request の環境変数読みは廃止）。不正値は fail-closed で起動拒否する。
    let expose_internal_errors = bool_env_at_startup("EXPOSE_INTERNAL_ERRORS")?;
    // OIDC 未構成時も OidcState::from_env_with は cookie_secure を見ないため、
    // ここでも受理値を検証して不正値を起動拒否する（fail-closed）。
    bool_env_at_startup("OIDC_COOKIE_SECURE")?;
    // JWT_REQUIRE_KID も共通 parse_bool_env で検証し、不正値は起動拒否する。
    let require_kid = bool_env_at_startup("JWT_REQUIRE_KID")?;
    // ALLOW_IPV4_LOCALHOST は per-request 読込のため起動拒否ではなく警告に留める。
    // network::ipv4_permitted で Valid(true) 以外→false（fail-closed）とする二段構えの理由を参照。
    // 非 UTF-8 も Invalid として同じ固定文言で警告し、生バイトはエコーしない。
    if !matches!(
        common::env::bool_env_state(common::env::read_env("ALLOW_IPV4_LOCALHOST")),
        common::env::BoolEnvState::Unset | common::env::BoolEnvState::Valid(_)
    ) {
        warn!(
            "ALLOW_IPV4_LOCALHOST must be one of 1/true/0/false; \
             ignoring invalid value (fail-closed)"
        );
    }
    // `from_env()` は不正な OIDC 設定で panic するため、同じ環境変数読み取りを行う
    // `from_env_with()` を直接呼び、Err を anyhow エラーとして起動失敗を伝播させる。
    // 本番必須設定の判定は共通バリデータの `required_present` を渡す（doctor と同じ）。
    let oidc_validation = validate_oidc_config_with(|name: &str| std::env::var(name));
    let oidc = oidc::OidcState::from_env_with(|name: &str| std::env::var(name))
        .map_err(|message| anyhow::anyhow!("invalid OIDC configuration: {message}"))?;
    // PINATA_JWT は共通分類器の EnvValue をそのまま production_config_errors へ渡す。
    // 非 UTF-8 は「未設定」として飲まず、同じ固定文言の起動拒否へつなぐ（値はエコーしない）。
    let pinata_jwt_env = common::env::read_env("PINATA_JWT");
    // 起動時に一度だけ解決して AppState へ保持する（per-request の read_env は廃止）。
    // doctor と同じ production_config_errors 判定で、実トークンのみ Some となる。
    let pinata_jwt = resolve_pinata_jwt(pinata_jwt_env.clone());
    // AUDIT_EXPECT_ROOT は PINATA_JWT と同じ設定フェーズで一度だけ読み、
    // 未設定 / 非 UTF-8 を「未設定」と混同しない。hex 検証は共有ヘルパへ委譲する。
    let audit_expect_root_env = common::env::read_env("AUDIT_EXPECT_ROOT");
    // DATABASE_URL は read_env で一度だけ読み、未設定 / 非 UTF-8 を「未設定」と混同しない。
    // 本番相当では production_database_url_error が固定文言で起動拒否し、開発（mock 有効）では
    // 従来どおり file:local.db へフォールバックする（値はエコーしない）。
    let database_url_env = common::env::read_env("DATABASE_URL");
    // DB 接続先と symlink 判定・ロック導出で同じ値を使う（前後空白を trim）。
    // 本番相当は上の検査で絶対 file: パスが必須であり、開発のみ暗黙既定へフォールバックする。
    let db_url = match &database_url_env {
        common::env::EnvValue::Utf8(value) => value.trim().to_string(),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => {
            "file:local.db".to_string()
        }
    };
    let local_path = if !is_remote_database_url(&db_url) {
        Some(db_url.strip_prefix("file:").unwrap_or(&db_url).to_string())
    } else {
        None
    };
    let mut config_errors = production_config_errors(
        allow_mock_auth,
        oidc_validation.required_present,
        pinata_jwt_env,
    );
    config_errors.extend(production_database_url_error(
        allow_mock_auth,
        database_url_env.clone(),
    ));
    // ADR-0013 P2: 本番相当では DB の file: パスが symlink なら起動拒否する。
    // DB 生成・lock 取得より前の設定フェーズで確定させ、部分適用を残さない（値は非エコー）。
    if let Some(path) = &local_path
        && let Some(message) = production_database_symlink_error(allow_mock_auth, path)
    {
        config_errors.push(message);
    }
    // AUDIT_EXPECT_ROOT も DB 接続・マイグレーション・instance.lock・FK 検査より前に
    // 起動拒否を確定させる（doctor の audit_expect_root と同じ共有判定）。
    config_errors.extend(production_audit_expect_root_error(
        allow_mock_auth,
        audit_expect_root_env,
    ));
    // ALLOWED_ORIGINS も同じ設定フェーズで検証する。本番相当では未設定・非 UTF-8・
    // 空・全不正を fail-closed で起動拒否し、doctor の allowed_origins と共有判定する。
    let allowed_origins_env = common::env::read_env("ALLOWED_ORIGINS");
    config_errors.extend(production_allowed_origins_error(
        allow_mock_auth,
        allowed_origins_env.clone(),
    ));
    // 決済 HD 派生は xpub のみを受け付ける。旧 PAYMENT_RECEIVING_XPRV の設定や
    // PAYMENT_RECEIVING_XPUB への xprv 注入は、mock の有無にかかわらず起動拒否する
    // （API サーバプロセスが秘密拡張鍵を保持しないための fail-closed）。
    // 同じ EnvValue を後段の解決でも再利用し、環境変数の再読はしない。
    let payment_xpub_env = common::env::read_env("PAYMENT_RECEIVING_XPUB");
    let payment_xprv_env = common::env::read_env("PAYMENT_RECEIVING_XPRV");
    if let Some(message) =
        payments::receiving_xpub_startup_error(&payment_xpub_env, &payment_xprv_env)
    {
        config_errors.push(message);
    }
    // ALLOW_MOCK_AUTH=1 と本番相当設定の併用は doctor の
    // mock_auth_with_production_config と同じ共有ヘルパで起動拒否する。
    // モック経由で任意 user_hash の JWT が発行される状態をここで防ぐ（値は非エコー）。
    if let Some(message) =
        mock_auth_with_production_config_error(allow_mock_auth, |name: &str| std::env::var(name))
    {
        config_errors.push(message);
    }
    if !config_errors.is_empty() {
        return Err(anyhow::anyhow!(
            "Production configuration is incomplete: {}",
            config_errors.join("; ")
        ));
    }

    // R2-SERVER: JWT 鍵（HS256 秘密長 / RSA PEM / 検証鍵 / JWT_REQUIRE_KID 整合）と
    // AGE ポリシーは DB 接続・マイグレーション・instance.lock・FK 検査より前の
    // この設定フェーズで確定させる。設定エラーで起動失敗しても部分適用 DB/ロックが
    // 残らないことを保証する（ロック取得後のエラー経路は下流の guard で保険をかける）。
    let rsa_pem_env = common::env::read_env("JWT_RSA_PRIVATE_KEY_PEM");
    let jwt_secret_env = common::env::read_env("JWT_SECRET");
    let verification_keys_env = common::env::read_env("JWT_RSA_VERIFICATION_KEYS");
    // JWT の非 UTF-8 を「未設定」と混同すると RS256 → HS256 へ黙って倒れるため起動拒否する。
    // 分類は doctor と同じ env_value_for_use を使い、固定文言のみを返す。
    for (name, value) in [
        ("JWT_RSA_PRIVATE_KEY_PEM", &rsa_pem_env),
        ("JWT_SECRET", &jwt_secret_env),
        ("JWT_RSA_VERIFICATION_KEYS", &verification_keys_env),
    ] {
        if let Some(warning) = env_value_for_use(name, value).1 {
            return Err(anyhow::anyhow!("{warning}; refusing to start"));
        }
    }
    let (rsa_pem, _) = env_value_for_use("JWT_RSA_PRIVATE_KEY_PEM", &rsa_pem_env);
    let (jwt_secret, _) = env_value_for_use("JWT_SECRET", &jwt_secret_env);
    let (verification_keys, _) =
        env_value_for_use("JWT_RSA_VERIFICATION_KEYS", &verification_keys_env);
    let jwt_keys = jwt_keys_from_env(
        rsa_pem.map(ToString::to_string),
        jwt_secret.map(ToString::to_string),
        verification_keys,
        require_kid,
    )
    .map_err(|e| anyhow::anyhow!(e))?;
    tracing::info!("JWT signing algorithm: {}", jwt_keys.algorithm_name());

    let age_policy = common::age::AgePolicy::from_env()
        .map_err(|e| anyhow::anyhow!("Invalid age policy configuration: {e}"))?;
    tracing::info!(
        "Age policy: default_minimum_age={}, country_overrides={}, configuration_satisfied={}, require_explicit_configuration={}, enforcement_mode={}, settings_always_public={}",
        age_policy.default_minimum_age,
        age_policy.country_minimums.len(),
        age_policy.configuration_satisfied(),
        age_policy.require_explicit_configuration,
        age_policy.enforcement_mode,
        age_policy.settings_always_public
    );

    // db_url / local_path は設定フェーズで一度だけ解決済み（検証と接続で同じ値を使う）。
    // DATABASE_TOKEN も共通分類器で一度だけ読む。非 UTF-8 は「未設定」として
    // 空トークンへ倒さず、固定文言で起動拒否する（値・生バイトはエコーしない）。
    // sign_audit_export の database_token_from_env_value と同じ契約。
    let db_token = database_token_from_env_value(common::env::read_env("DATABASE_TOKEN"))?;

    // 書き込み用接続と読取プールを分離する。同一 Database から複数接続を
    // 開き、ローカル DB には WAL + busy_timeout を全接続へ明示設定する
    // （journal_mode はファイル永続 + busy_timeout は接続単位のため両方必要）。
    // in-memory DB は接続ごとに別 DB になるため、書き込み接続を共用する
    // 単一接続プールへ倒し、読取側は write_lock で直列化する。
    let (db, read_pool) = if let Some(path) = &local_path {
        let database = Builder::new_local(path).build().await?;
        let connection = database.connect()?;
        enable_wal_and_busy_timeout(&connection).await?;
        // SQLite/libSQL の FK 制約はコネクション単位。migration より前に有効化する。
        // これにより 012_favorites の ON DELETE CASCADE などが本番でも効く。
        enable_foreign_keys(&connection).await?;
        let read_pool = if path == ":memory:" {
            ReadDbPool::single_shared(Arc::new(connection.clone()))
        } else {
            let mut read_connections = Vec::with_capacity(READ_POOL_SIZE);
            for _ in 0..READ_POOL_SIZE {
                let read_connection = database.connect()?;
                enable_wal_and_busy_timeout(&read_connection).await?;
                enable_foreign_keys(&read_connection).await?;
                read_connections.push(Arc::new(read_connection));
            }
            ReadDbPool::separate(read_connections)
        };
        (connection, read_pool)
    } else {
        // リモート DB では PRAGMA がコネクション単位で効かないため、書き込み側で
        // 参照整合性を担保する必要がある（単一ライター警告とは別に明示する）。
        warn!(
            "remote DB configured: `PRAGMA foreign_keys = ON` is per-connection and not enforced; ensure referential integrity at the writer"
        );
        let database = Builder::new_remote(db_url, db_token).build().await?;
        let connection = database.connect()?;
        let mut read_connections = Vec::with_capacity(READ_POOL_SIZE);
        for _ in 0..READ_POOL_SIZE {
            read_connections.push(Arc::new(database.connect()?));
        }
        (connection, ReadDbPool::separate(read_connections))
    };
    // 停止時チェックポイントの対象はローカルファイル DB のみ（in-memory / リモートは対象外）。
    let db_is_local_file = local_path.as_deref().is_some_and(|path| path != ":memory:");

    // 単一ライター運用を起動時に強制する。ロックファイルを原子的に作成し、
    // 第二インスタンスの起動を fail-closed で拒否する。
    // リモート DB はこの排他が使えないため警告に留める。
    let instance_lock = if let Some(path) = &local_path {
        // canonicalize 後の実パスからロック名を導出し、別 symlink 経由の起動でも
        // 同一 DB なら同じロックを共有する（本番では symlink 自体を既に拒否済み）。
        let lock_path = database_lock_path(path);
        acquire_instance_lock(&lock_path)?;
        tracing::info!("single-writer lock acquired: {lock_path}");
        Some(lock_path)
    } else {
        warn!("remote DB configured: single-writer lock is not enforced; ensure only one writer");
        None
    };
    // R2-SERVER: ここからの早期 return（migration / FK 検査 / リスナ bind 等）でも
    // instance.lock を残さないためのガード。成功経路の明示削除は末尾で維持する。
    let mut instance_lock_guard = instance_lock
        .as_ref()
        .map(|path| InstanceLockGuard::new(path.clone()));

    // Run database migrations
    migration::run_migrations(&db).await?;
    // Detect checksum drift in already-applied migrations
    migration::verify_migrations(&db).await?;

    // FK 有効化後に孤立行が残っていないか検査する。本番相当（mock 無効）では孤立行の
    // 検出・検査失敗を fail-closed で起動拒否とし、是正 CLI は設けない（ADR-0010）。
    // 開発（mock 有効）では起動を止めず warn のみとする。`PRAGMA foreign_key_check` は
    // `PRAGMA foreign_keys`（コネクション設定）とは別に動作するためリモート DB も対象。
    match find_foreign_key_violations(&db).await {
        Ok(violations) if !violations.is_empty() => {
            if let Some(message) = foreign_key_startup_error(allow_mock_auth, &violations, false) {
                return Err(anyhow::anyhow!(message));
            }
            warn!(
                "foreign key check found {} orphaned row(s): {}",
                violations.len(),
                violations.join("; ")
            );
        }
        Ok(_) => {}
        Err(e) => {
            if let Some(message) = foreign_key_startup_error(allow_mock_auth, &[], true) {
                return Err(anyhow::anyhow!(message));
            }
            warn!("foreign key check could not be completed: {e}");
        }
    }

    // IPFS / 決済の環境変数は read_env で一度だけ読み、
    // 「未設定」「非 UTF-8」「有効な UTF-8」を区別する（値・生バイトはエコーしない）。
    // JWT 鍵と AGE ポリシーは DB 接触前の設定フェーズへ移動済み。
    let ipfs_gateways_env = common::env::read_env("IPFS_GATEWAYS");
    let ipfs_timeout_env = common::env::read_env("IPFS_TIMEOUT_SECS");
    let ipfs_attempts_env = common::env::read_env("IPFS_MAX_ATTEMPTS");
    let payment_address_env = common::env::read_env("PAYMENT_RECEIVING_ADDRESS");
    // PAYMENT_RECEIVING_XPUB / 旧 PAYMENT_RECEIVING_XPRV は設定フェーズ（DB 接触前）で
    // 読み済みのため、ここでは再読しない。

    // IPFS の非 UTF-8 は固定文言の警告のうえ未設定として扱う（fail-closed）。
    let (gateways_value, warning) = env_value_for_use("IPFS_GATEWAYS", &ipfs_gateways_env);
    if let Some(warning) = warning {
        warn!("{warning}");
    }
    let ipfs_gateways = ipfs_gateways(gateways_value);
    if ipfs_gateways.is_empty() {
        warn!("IPFS_GATEWAYS is empty; content retrieval will fail");
    } else {
        tracing::info!(
            "IPFS_GATEWAYS: {} gateway(s) configured",
            ipfs_gateways.len()
        );
    }
    let (timeout_value, timeout_warning) = numeric_env_value_in_range(
        "IPFS_TIMEOUT_SECS",
        &ipfs_timeout_env,
        IPFS_TIMEOUT_BOUNDS.0,
        IPFS_TIMEOUT_BOUNDS.1,
    );
    if let Some(warning) = timeout_warning {
        warn!("{warning}");
    }
    let ipfs_timeout = ipfs_timeout(timeout_value);
    let (attempts_value, attempts_warning) = numeric_env_value_in_range(
        "IPFS_MAX_ATTEMPTS",
        &ipfs_attempts_env,
        IPFS_MAX_ATTEMPTS_BOUNDS.0,
        IPFS_MAX_ATTEMPTS_BOUNDS.1,
    );
    if let Some(warning) = attempts_warning {
        warn!("{warning}");
    }
    let ipfs_max_attempts = ipfs_max_attempts(attempts_value);

    // 決済の非 UTF-8 も固定文言の警告へ倒し、未設定と同じく機能を無効化する。
    let (payment_address, warning) =
        env_value_for_use("PAYMENT_RECEIVING_ADDRESS", &payment_address_env);
    if let Some(warning) = warning {
        warn!("{warning}");
    }
    let payment_receiving_address = payment_address
        .filter(|address| {
            if payments::is_valid_eth_address(address) {
                true
            } else {
                warn!("PAYMENT_RECEIVING_ADDRESS is not a valid 0x address; payment orders are disabled");
                false
            }
        })
        .map(ToString::to_string);

    if oidc.is_none() {
        tracing::info!("OIDC is not configured; JPKI OIDC endpoints are disabled");
    }
    if jpki_trust_anchor.is_none() {
        tracing::info!("JPKI_TRUST_ANCHOR is not configured; certificate presentation is disabled");
    }

    // xpub の検証は設定フェーズの receiving_xpub_startup_error で確定済みであり、
    // ここでの再検証は AppState へ秘密鍵を含めないための二段目の防御である。
    let (payment_xpub, warning) = env_value_for_use("PAYMENT_RECEIVING_XPUB", &payment_xpub_env);
    if let Some(warning) = warning {
        warn!("{warning}");
    }
    let payment_receiving_xpub = payment_xpub
        .map(str::trim)
        .filter(|xpub| !xpub.is_empty())
        .filter(|xpub| {
            if payments::derive_receiving_address(xpub, 0).is_ok() {
                true
            } else {
                warn!("PAYMENT_RECEIVING_XPUB is invalid; HD derivation is disabled");
                false
            }
        })
        .map(ToString::to_string);

    // TRUSTED_PROXY_CIDRS を起動時に評価する（不正な要素は警告され無視される）。
    // ログも範囲解決と同じ read_env ベースの分類結果を使い、非 UTF-8 は
    // 「設定済み」として扱わず空範囲（fail-closed）であることを示す。
    let trusted_proxy_cidrs_state = network::trusted_proxy_cidrs_state();
    let trusted_proxy_ranges = network::trusted_proxy_ranges();
    match trusted_proxy_cidrs_state {
        common::env::EnvValue::Utf8(_) => tracing::info!(
            "TRUSTED_PROXY_CIDRS: {} valid range(s) enabled",
            trusted_proxy_ranges.len()
        ),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => {
            tracing::info!("TRUSTED_PROXY_CIDRS: not configured");
        }
    }

    // AGE ポリシーは前述の DB 接触前フェーズで解決済み（age_policy はそこで束縛）。

    // R2-REMOTE-REVOKE: 起動時ロードのメモリは positive-only 失効キャッシュとして残す。
    // 失効済みの sub 閾値 / sid のみを保持し、認証時の判定は DB を正本として行う。
    // miss 時に必ず DB を照会し、否定結果はキャッシュしない（他インスタンスの
    // 失効を取りこぼさないため）。周期/起動 purge が同じカットオフで DB 行を削除した
    // ときは、削除 sid をこの positive-only キャッシュからも反映的に削除する。
    // 永続化済みの sub 失効閾値を起動時にロードする。
    let revoked_subs_before = {
        let mut rows = db
            .query("SELECT sub, revoked_at FROM revoked_subs", ())
            .await?;
        let mut map = HashMap::new();
        while let Some(row) = rows.next().await? {
            let sub: String = row.get(0)?;
            let revoked_at: i64 = row.get(1)?;
            map.insert(sub, revoked_at as usize);
        }
        Arc::new(Mutex::new(map))
    };

    // 永続化済みの失効 sid を起動時にロードする（再起動でログアウトが無効化されない）。
    let revoked_sessions = {
        let mut rows = db.query("SELECT sid FROM revoked_sessions", ()).await?;
        let mut set = HashSet::new();
        while let Some(row) = rows.next().await? {
            let sid: String = row.get(0)?;
            set.insert(sid);
        }
        Arc::new(Mutex::new(set))
    };

    // MODERATION_OPERATOR_HASHES は common::env::read_env で分類する（値・生バイトは保持しない）。
    // 非 UTF-8 は固定文言警告のうえ未設定扱い（fail-closed）とし、BAN/UNBAN/UNPIN が
    // 全拒否になる設定ミスを明示する。doctor の production 診断と同じ文言を共有する。
    let moderation_operators_env = common::env::read_env("MODERATION_OPERATOR_HASHES");
    let moderation_operators_value = match &moderation_operators_env {
        common::env::EnvValue::Utf8(value) => Some(value.as_str()),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
    };
    if matches!(&moderation_operators_env, common::env::EnvValue::NonUtf8) {
        warn!("{MODERATION_OPERATORS_NON_UTF8_WARNING}");
    }
    let moderation_operators = Arc::new(moderation_operators(moderation_operators_value));
    if moderation_operators.is_empty() {
        warn!("MODERATION_OPERATOR_HASHES is not set: BAN/unban/unpin endpoints are disabled");
    }

    // 本番相当（モック認証無効）のみ IP 単位のレート制限と同時実行上限を有効化する。
    let rate_limit = if allow_mock_auth {
        None
    } else {
        use std::num::NonZeroU32;
        let rate_limit_env = common::env::read_env("RATE_LIMIT_PER_MIN");
        let (rate_limit_input, rate_limit_warning) = numeric_env_value_in_range(
            "RATE_LIMIT_PER_MIN",
            &rate_limit_env,
            RATE_LIMIT_PER_MIN_BOUNDS.0,
            RATE_LIMIT_PER_MIN_BOUNDS.1,
        );
        if let Some(warning) = rate_limit_warning {
            warn!("{warning}");
        }
        let concurrency_env = common::env::read_env("MAX_CONCURRENT_REQUESTS");
        let (concurrency_input, concurrency_warning) = numeric_env_value_in_range(
            "MAX_CONCURRENT_REQUESTS",
            &concurrency_env,
            MAX_CONCURRENT_REQUESTS_BOUNDS.0,
            MAX_CONCURRENT_REQUESTS_BOUNDS.1,
        );
        if let Some(warning) = concurrency_warning {
            warn!("{warning}");
        }
        let external_concurrency_env = common::env::read_env("MAX_CONCURRENT_EXTERNAL_REQUESTS");
        let (external_concurrency_input, external_concurrency_warning) = numeric_env_value_in_range(
            "MAX_CONCURRENT_EXTERNAL_REQUESTS",
            &external_concurrency_env,
            MAX_CONCURRENT_REQUESTS_BOUNDS.0,
            MAX_CONCURRENT_REQUESTS_BOUNDS.1,
        );
        if let Some(warning) = external_concurrency_warning {
            warn!("{warning}");
        }
        let per_min = rate_limit_per_min(rate_limit_input);
        let quota = governor::Quota::per_minute(
            NonZeroU32::new(per_min)
                .unwrap_or_else(|| unreachable!("rate_limit_per_min returns a positive value")),
        );
        Some(Arc::new(RateLimitState::new(
            governor::RateLimiter::keyed(quota),
            max_concurrent_requests(concurrency_input),
            max_concurrent_requests(external_concurrency_input),
        )))
    };

    let oidc_timeout_env = common::env::read_env("OIDC_HTTP_TIMEOUT_SECS");
    let (oidc_timeout_input, oidc_timeout_warning) = numeric_env_value_in_range(
        "OIDC_HTTP_TIMEOUT_SECS",
        &oidc_timeout_env,
        OIDC_HTTP_TIMEOUT_BOUNDS.0,
        OIDC_HTTP_TIMEOUT_BOUNDS.1,
    );
    if let Some(warning) = oidc_timeout_warning {
        warn!("{warning}");
    }
    let shared_state = Arc::new(AppState {
        db: Arc::new(db),
        read_db: read_pool,
        http_client: build_http_client_with_dns_policy(
            oidc_http_timeout(oidc_timeout_input),
            allow_mock_auth,
        )
        .map_err(|e| anyhow::anyhow!("Failed to build HTTP client: {e}"))?,
        jwt_keys: Arc::new(jwt_keys),
        allow_mock_auth,
        jpki_trust_anchor,
        expose_internal_errors,
        // 起動時に解決済みの PINATA_JWT（実トークンのみ Some、値はログへ出さない）。
        pinata_jwt,
        ipfs_gateways,
        ipfs_timeout,
        ipfs_max_attempts,
        payment_receiving_address,
        payment_receiving_xpub,
        payment_verifier: None,
        oidc,
        revoked_sessions,
        revoked_subs_before,
        age_policy,
        moderation_operators,
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        rate_limit,
        // 起動時の read_env 結果を唯一の情報源として解決済みの許可リストを保持する
        // （build_router は環境変数を再読せず、この値のみを使う）。
        allowed_origins: allowed_origins(
            match &allowed_origins_env {
                common::env::EnvValue::Utf8(value) => Some(value.as_str()),
                common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
            },
            allow_mock_auth,
        ),
    });

    let worker_db = Arc::clone(&shared_state.db);
    // 停止時 WAL チェックポイント用。shared_state は build_router へ move されるため先に複製する。
    let checkpoint_db = Arc::clone(&shared_state.db);
    let worker_oidc = shared_state.oidc.clone();
    let worker_metrics = Arc::clone(&shared_state.metrics);
    // 周期 purge が revoked_sessions の positive-only キャッシュも回収できるよう渡す。
    let worker_revoked_sessions = Arc::clone(&shared_state.revoked_sessions);
    // 周期 finalizer がレート制限キーを回収できるよう共有状態を渡す。
    let worker_rate_limit = shared_state.rate_limit.clone();
    // finalizer の JoinHandle 結果を検査する際に使う Metrics（shared_state は build_router へ move される）。
    let shutdown_metrics = Arc::clone(&shared_state.metrics);
    let shutdown_flag = Arc::clone(&shared_state.shutting_down);
    let app = build_router(shared_state);

    let finalize_interval_env = common::env::read_env("MODERATION_FINALIZE_INTERVAL_SECS");
    let (finalize_interval_input, finalize_interval_warning) = numeric_env_value_in_range(
        "MODERATION_FINALIZE_INTERVAL_SECS",
        &finalize_interval_env,
        MODERATION_FINALIZE_INTERVAL_BOUNDS.0,
        MODERATION_FINALIZE_INTERVAL_BOUNDS.1,
    );
    if let Some(warning) = finalize_interval_warning {
        warn!("{warning}");
    }
    let finalize_interval = moderation_finalize_interval(finalize_interval_input);
    // ADR-0013 P4: REQUEST_TIMEOUT_SECS も起動時に一度だけ検証し、不正値は固定警告のうえ
    // 既定 30 秒へフォールバックする（doctor 側の production 診断は親が接続する）。
    let request_timeout_env = common::env::read_env("REQUEST_TIMEOUT_SECS");
    let (_, request_timeout_warning) = numeric_env_value_in_range(
        "REQUEST_TIMEOUT_SECS",
        &request_timeout_env,
        REQUEST_TIMEOUT_SECS_BOUNDS.0,
        REQUEST_TIMEOUT_SECS_BOUNDS.1,
    );
    if let Some(warning) = request_timeout_warning {
        warn!("{warning}");
    }
    // ポート占有等の bind 失敗時に finalizer をデタッチしないよう、bind を先に行う。
    // BIND_ADDR / PORT は起動時に fail-closed で解決済み（未設定は `[::]:3000`）。
    let addr = bind_addr;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("openIllustration Backend listening on {}", addr);

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    // レート制限キーの sweep は finalize 周期に依存させない独立タスクで回す
    // （finalize が最大 3600 秒へ延びてもキー回収は RATE_LIMIT_SWEEP_INTERVAL）。
    let rate_limit_sweeper = tokio::spawn(run_rate_limit_sweeper(
        worker_rate_limit.clone(),
        Arc::clone(&shutdown_metrics),
        shutdown_rx.clone(),
        RATE_LIMIT_SWEEP_INTERVAL,
    ));
    let finalizer = tokio::spawn(run_moderation_finalizer_with_cleanup(
        worker_db,
        worker_oidc,
        finalize_interval,
        shutdown_rx,
        worker_metrics,
        FinalizerCleanupContext {
            rate_limit: worker_rate_limit,
            revoked_sessions: Some(worker_revoked_sessions),
        },
    ));

    let drain_timeout_env = common::env::read_env("GRACEFUL_DRAIN_TIMEOUT_SECS");
    let (drain_timeout_input, drain_timeout_warning) = numeric_env_value_in_range(
        "GRACEFUL_DRAIN_TIMEOUT_SECS",
        &drain_timeout_env,
        GRACEFUL_DRAIN_TIMEOUT_BOUNDS.0,
        GRACEFUL_DRAIN_TIMEOUT_BOUNDS.1,
    );
    if let Some(warning) = drain_timeout_warning {
        warn!("{warning}");
    }
    let drain_timeout = graceful_drain_timeout(drain_timeout_input);
    // ドレイン上限は「shutdown シグナルを受けた後」にだけ適用する。
    // server future 全体を timeout で包むと、シグナルが無い通常運用でも
    // drain_timeout（既定30秒）でプロセスが終了してしまう。
    let drain_watch = shutdown_tx.subscribe();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        // 先に readiness を 503 へ切り替え、LB がヘルスチェックでこのインスタンスを
        // 除外できる窓を作ってから drain を開始する（新規リクエストの到着を減らす）。
        shutdown_flag.store(true, std::sync::atomic::Ordering::Release);
        let _ = shutdown_tx.send(());
        tokio::time::sleep(READINESS_DRAIN_WINDOW).await;
    });

    // シグナル前は無期限で待ち、シグナル receipt 後だけ drain_timeout を適用する。
    let mut server = std::pin::pin!(server.into_future());
    await_server_with_drain_timeout(server.as_mut(), drain_watch, drain_timeout)
        .await
        .map_err(AppError::Internal)?;
    match finalizer.await {
        Ok(()) => {}
        Err(error) => {
            tracing::error!("Moderation finalizer task failed: {}", error);
            shutdown_metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    match rate_limit_sweeper.await {
        Ok(()) => {}
        Err(error) => {
            tracing::error!("Rate limit sweeper task failed: {}", error);
        }
    }
    // サーバー・周期タスク停止後に WAL をメイン DB へ適用する。
    // バックアップ窓は停止後に VACUUM INTO を取るため失敗しても起動失敗にはせず、
    // instance.lock 削除（バックアップ/復元側のサイドカー拒否の前提）より前に警告として残す。
    if db_is_local_file {
        match checkpoint_wal(&checkpoint_db).await {
            Ok(()) => tracing::info!("WAL checkpoint completed before shutdown"),
            Err(error) => tracing::warn!("WAL checkpoint failed during shutdown: {error}"),
        }
    }
    // ロックファイルを削除して次の起動を許可する。
    if let Some(path) = instance_lock {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            // 既に削除済み（別プロセスが回収した等）は正常系として扱う。
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(
                    "Failed to remove instance lock file {}: kind={:?}, error={}",
                    path,
                    error.kind(),
                    error
                );
            }
        }
    }
    // 成功経路の明示削除が済んだのでエラー経路ガードを解除する（二重削除しない）。
    if let Some(guard) = &mut instance_lock_guard {
        guard.disarm();
    }
    Ok(())
}

/// 停止シグナル受領後、readiness を先に 503 へ切り替えてから graceful shutdown を
/// 開始するためのドレイン窓。LB のヘルスチェック間隔を考慮した固定値（値はログへ出さない）。
const READINESS_DRAIN_WINDOW: Duration = Duration::from_secs(5);

/// サーバー future を「シグナル受信前は無期限、受信後は drain_timeout のみ」で待つ。
///
/// `timeout(drain_timeout, server)` とするとシグナルが無い通常運用でも
/// drain_timeout 経過でプロセスが終了するため、watch の changed() を境に分岐する。
pub(crate) async fn await_server_with_drain_timeout(
    mut server: std::pin::Pin<&mut dyn std::future::Future<Output = Result<(), std::io::Error>>>,
    mut drain_watch: tokio::sync::watch::Receiver<()>,
    drain_timeout: std::time::Duration,
) -> Result<(), String> {
    tokio::select! {
        result = &mut server => result.map_err(|e| e.to_string()),
        changed = drain_watch.changed() => {
            if changed.is_err() {
                return Err("shutdown watch channel closed".to_string());
            }
            match tokio::time::timeout(drain_timeout, server.as_mut()).await {
                Ok(result) => result.map_err(|e| e.to_string()),
                Err(_) => Err("drain timed out".to_string()),
            }
        }
    }
}

/// SIGINT / SIGTERM を待つ。受信後は `axum::serve` が処理中リクエストの完了を待って停止する。
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            // Ctrl-C を購読できない場合は SIGTERM のみで停止する（SIGTERM 側と対称）。
            tracing::warn!("Failed to register Ctrl-C signal handler; waiting for SIGTERM only");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        } else {
            // SIGTERM を購読できない場合は ctrl-c のみで停止する。
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Shutdown signal received; draining in-flight requests");
}

#[cfg(test)]
mod instance_lock_tests {
    use super::{parse_instance_lock, read_proc_starttime};

    #[test]
    fn parse_instance_lock_supports_new_and_legacy_formats() {
        assert_eq!(parse_instance_lock("12345\n67890\n"), (12345, Some(67890)));
        assert_eq!(parse_instance_lock("12345\n"), (12345, None));
        assert_eq!(
            parse_instance_lock(" 12345 \n 67890 \n"),
            (12345, Some(67890))
        );
        assert_eq!(parse_instance_lock("not-a-pid\n"), (0, None));
    }

    #[test]
    fn read_proc_starttime_matches_proc_stat_field_22() {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", std::process::id())) else {
            return; // /proc が無い環境ではスキップ
        };
        // テストバイナリ名に空白や ')' は含まれないため、単純な split でも field 22 が取れる。
        // 独立した取り出し方で starttime のフィールド位置を検証する。
        let expected = stat
            .split_whitespace()
            .nth(21)
            .and_then(|value| value.parse::<u64>().ok());
        assert!(expected.is_some());
        assert_eq!(read_proc_starttime(std::process::id()), expected);
    }
}
