use axum::http::HeaderValue;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::time::Duration;
use tracing::warn;

use crate::*;

/// `BIND_ADDR` 未設定時の既定ポート。現行の `[::]:3000` と等価。
pub(crate) const DEFAULT_BIND_PORT: u16 = 3000;
/// 特権ポート（<1024）は起動拒否する。
pub(crate) const MIN_NON_PRIVILEGED_PORT: u16 = 1024;
/// `BIND_ADDR` が不正なときの固定文言（値・生バイトはエコーしない）。
pub const BIND_ADDR_INVALID: &str = "BIND_ADDR is not a valid IP address; refusing to start";
/// `PORT` が不正・特権・範囲外のときの固定文言（値・生バイトはエコーしない）。
pub const PORT_INVALID: &str = "PORT must be a port number in 1024..=65535; refusing to start";

/// `BIND_ADDR` / `PORT` を起動時に fail-closed で解決する単一情報源。
///
/// `common::env::read_env` の分類結果をそのまま受け、未設定なら `[::]:3000`、
/// 非 UTF-8・不正 IP・不正/特権/範囲外ポートなら固定文言の `Err` を返す。
/// 値や生バイトはエラーへ含めない。
pub fn resolve_bind_addr(
    bind: common::env::EnvValue,
    port: common::env::EnvValue,
) -> Result<SocketAddr, &'static str> {
    let ip = match bind {
        common::env::EnvValue::Missing => std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
        common::env::EnvValue::Utf8(value) => value
            .parse::<std::net::IpAddr>()
            .map_err(|_| BIND_ADDR_INVALID)?,
        common::env::EnvValue::NonUtf8 => return Err(BIND_ADDR_INVALID),
    };
    let port = match port {
        common::env::EnvValue::Missing => DEFAULT_BIND_PORT,
        common::env::EnvValue::Utf8(value) => value.parse::<u16>().map_err(|_| PORT_INVALID)?,
        common::env::EnvValue::NonUtf8 => return Err(PORT_INVALID),
    };
    if port < MIN_NON_PRIVILEGED_PORT {
        return Err(PORT_INVALID);
    }
    Ok(SocketAddr::new(ip, port))
}

/// 数値系 env の受理範囲。起動時警告（`numeric_env_value_in_range`）と実パーサが
/// 同じ定数を参照し、片方だけの変更で境界がずれることを防ぐ（単一情報源）。
pub(crate) const RATE_LIMIT_PER_MIN_BOUNDS: (u32, u32) = (1, 600);
pub(crate) const MAX_CONCURRENT_REQUESTS_BOUNDS: (usize, usize) = (1, 256);
pub(crate) const IPFS_TIMEOUT_BOUNDS: (u64, u64) = (1, 300);
pub(crate) const IPFS_MAX_ATTEMPTS_BOUNDS: (usize, usize) = (1, 5);
pub(crate) const OIDC_HTTP_TIMEOUT_BOUNDS: (u64, u64) = (1, 60);
pub(crate) const GRACEFUL_DRAIN_TIMEOUT_BOUNDS: (u64, u64) = (1, 300);
pub(crate) const MODERATION_FINALIZE_INTERVAL_BOUNDS: (u64, u64) = (30, 3600);
/// ADR-0013 P4: `REQUEST_TIMEOUT_SECS` の受理範囲。drain と同じ 1..=300。
pub const REQUEST_TIMEOUT_SECS_BOUNDS: (u64, u64) = (1, 300);
/// ADR-0013 P4: 未設定・不正値時の既定（graceful drain の既定 30 秒と整合）。
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;

/// `RATE_LIMIT_PER_MIN` を解析する。未設定・不正値・範囲外は既定の 60/分。
pub fn rate_limit_per_min(env_value: Option<&str>) -> u32 {
    const DEFAULT: u32 = 60;
    let (min, max) = RATE_LIMIT_PER_MIN_BOUNDS;
    env_value
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|n| (min..=max).contains(n))
        .unwrap_or(DEFAULT)
}

/// `MAX_CONCURRENT_REQUESTS`（および外部取得系の
/// `MAX_CONCURRENT_EXTERNAL_REQUESTS`）を解析する。
/// 未設定・不正値・範囲外は既定の 16。
pub fn max_concurrent_requests(env_value: Option<&str>) -> usize {
    const DEFAULT: usize = 16;
    let (min, max) = MAX_CONCURRENT_REQUESTS_BOUNDS;
    env_value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|n| (min..=max).contains(n))
        .unwrap_or(DEFAULT)
}

/// 数値系環境変数が非 UTF-8 だったときの固定警告（キー名のみ、値・生バイトはエコーしない）。
pub fn numeric_env_non_utf8_warning(name: &str) -> String {
    format!("{name} is not valid UTF-8; using default")
}

/// `common::env::EnvValue` を数値パーサの入力と固定警告へ変換する。
///
/// 未設定・非 UTF-8 は `None` として既定値フォールバックへ倒し、
/// 非 UTF-8 のみ固定文言の警告を併返す（生バイトは保持しない）。
/// UTF-8 の値はそのままパーサへ渡し、範囲外・不正値の判定はパーサ側が担う。
pub fn numeric_env_value<'a>(
    name: &str,
    value: &'a common::env::EnvValue,
) -> (Option<&'a str>, Option<String>) {
    match value {
        common::env::EnvValue::Utf8(raw) => (Some(raw.as_str()), None),
        common::env::EnvValue::Missing => (None, None),
        common::env::EnvValue::NonUtf8 => (None, Some(numeric_env_non_utf8_warning(name))),
    }
}

/// [`numeric_env_value`] を範囲付きで拡張し、NonUtf8 に加えて
/// 「正規化後の値が入力と一致しない」（typo・前後空白・範囲外）も検出する。
///
/// 警告にはキー名と受理範囲だけを含め、入力値・正規化後の値・生バイトは
/// 一切エコーしない。doctor が個別に行っている「生のパース値 vs 正規化後の値」
/// 比較を `run()` 側へ集約する共通判定（doctor.rs は担当外のためまず run() のみ）。
pub fn numeric_env_value_in_range<'a, T>(
    name: &str,
    value: &'a common::env::EnvValue,
    min: T,
    max: T,
) -> (Option<&'a str>, Option<String>)
where
    T: Copy + PartialOrd + std::str::FromStr + std::fmt::Display,
{
    let (input, non_utf8_warning) = numeric_env_value(name, value);
    if non_utf8_warning.is_some() {
        return (input, non_utf8_warning);
    }
    let Some(raw) = input else {
        return (None, None);
    };
    // 受理範囲内の数値へ正規化した文字列が入力と一致しないなら、
    // タイポ・前後空白・範囲外のいずれかとして固定文言で警告する。
    let normalized = raw
        .parse::<T>()
        .ok()
        .filter(|parsed| *parsed >= min && *parsed <= max)
        .map(|parsed| parsed.to_string());
    if normalized.as_deref() == Some(raw) {
        (input, None)
    } else {
        (
            input,
            Some(format!(
                "{name} is invalid or outside {min}..={max}; using default"
            )),
        )
    }
}

/// `LOG_FORMAT` の分類結果。未設定・`text` は人間向け、`json` は構造化ログ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormatState {
    /// テキスト形式（未設定を含む）。
    Text,
    /// 1行1JSONの構造化ログ。
    Json,
    /// 受理値外（タイポ・非 UTF-8）。テキスト形式へフォールバックする。
    Invalid,
}

/// 不正な `LOG_FORMAT` に対する固定警告（値・生バイトは一切含めない）。
pub const LOG_FORMAT_INVALID_WARNING: &str =
    "LOG_FORMAT must be json or text; using text (invalid value)";

/// `common::env::EnvValue` を `LOG_FORMAT` の状態へ分類する。
/// 受理値は大小文字不問の `json` / `text` と未設定。それ以外は `Invalid`。
pub fn log_format_state(value: common::env::EnvValue) -> LogFormatState {
    match value {
        common::env::EnvValue::Missing => LogFormatState::Text,
        common::env::EnvValue::Utf8(raw) if raw.eq_ignore_ascii_case("json") => {
            LogFormatState::Json
        }
        common::env::EnvValue::Utf8(raw) if raw.eq_ignore_ascii_case("text") => {
            LogFormatState::Text
        }
        common::env::EnvValue::Utf8(_) | common::env::EnvValue::NonUtf8 => LogFormatState::Invalid,
    }
}

/// `RUST_LOG` が不正だったときの固定警告（値・生バイトは一切含めない）。
pub const RUST_LOG_INVALID_WARNING: &str =
    "RUST_LOG is not a valid filter directive; using the default filter (info; value redacted)";

/// `common::env::EnvValue` を `RUST_LOG` の EnvFilter と固定警告へ変換する。
///
/// `EnvFilter::try_from_default_env()` を直接呼ばず、`read_env` / `classify` の
/// 分類結果を受け取る。未設定は既定 `info`、非 UTF-8・空・不正フィルタは
/// 固定文言の警告を添えて既定 `info` へフォールバックする。
/// 値や生バイトは保持・出力しない。
pub fn rust_log_filter(
    value: &common::env::EnvValue,
) -> (tracing_subscriber::EnvFilter, Option<&'static str>) {
    let default = || tracing_subscriber::EnvFilter::new("info");
    match value {
        common::env::EnvValue::Missing => (default(), None),
        common::env::EnvValue::NonUtf8 => (default(), Some(RUST_LOG_INVALID_WARNING)),
        common::env::EnvValue::Utf8(raw) => {
            if raw.trim().is_empty() {
                return (default(), Some(RUST_LOG_INVALID_WARNING));
            }
            match tracing_subscriber::EnvFilter::try_new(raw) {
                Ok(filter) => (filter, None),
                Err(_) => (default(), Some(RUST_LOG_INVALID_WARNING)),
            }
        }
    }
}

/// `RUST_LOG` でフィルタ可能なログ subscriber を初期化する。未設定時は INFO。
/// タイムスタンプは RFC 3339 (UTC)。
/// `RUST_LOG` / `LOG_FORMAT` は `common::env::read_env` で一度だけ読み、
/// 不正値は固定文言の警告のうえ既定（info / テキスト形式）へフォールバックする。
pub(crate) fn init_tracing() {
    let (filter, rust_log_warning) = rust_log_filter(&common::env::read_env("RUST_LOG"));
    let log_format = log_format_state(common::env::read_env("LOG_FORMAT"));
    if log_format == LogFormatState::Json {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .with_timer(tracing_subscriber::fmt::time::UtcTime::rfc_3339())
            .with_current_span(false)
            .with_span_list(false)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_timer(tracing_subscriber::fmt::time::UtcTime::rfc_3339())
            .init();
    }
    // subscriber 初期化後に出す（初期化前の warn! は捨てられるため）。
    if let Some(warning) = rust_log_warning {
        warn!("{warning}");
    }
    if log_format == LogFormatState::Invalid {
        warn!("{LOG_FORMAT_INVALID_WARNING}");
    }
}

/// PINATA_JWT の本番設定エラーを共通判定する単一情報源。
///
/// `production_config_errors` と `pinata_jwt_production_like` が同じ判定を共有する。
/// 未設定・非 UTF-8・空白のみ・開発用 `mock_jwt`（前後空白を含む）を拒否し、
/// 固定文言のみを返す（値やトークンは保持・出力しない）。`allow_mock_auth` には依存しない。
pub(crate) fn pinata_jwt_production_error(value: &common::env::EnvValue) -> Option<&'static str> {
    match value {
        common::env::EnvValue::Missing => Some("PINATA_JWT is not configured"),
        // 非 UTF-8 は「未設定」と混同せず、既存固定文言で拒否（生バイトはエコーしない）。
        common::env::EnvValue::NonUtf8 => Some("PINATA_JWT is empty"),
        common::env::EnvValue::Utf8(raw) => {
            // 空白・タブ・改行のみの値も空とみなし fail-closed（値はエコーしない）。
            if raw.trim().is_empty() {
                Some("PINATA_JWT is empty")
            }
            // 前後の空白付きモック値も開発用として拒否（値はエコーしない）。
            else if raw.trim() == "mock_jwt" {
                Some("PINATA_JWT is the development mock value")
            } else {
                None
            }
        }
    }
}

/// 本番相当（モック認証無効）で起動する前に必須設定を検査する。
/// 開発用のフォールバックがそのまま本番へ持ち込まれないようにする（fail-closed）。
/// 秘密情報の値は返さず、どの設定が不足しているかだけを返す。
pub fn production_config_errors(
    allow_mock_auth: bool,
    oidc_configured: bool,
    pinata_jwt: common::env::EnvValue,
) -> Vec<&'static str> {
    if allow_mock_auth {
        return Vec::new();
    }
    let mut errors = Vec::new();
    if !oidc_configured {
        errors.push("OIDC is not configured (OIDC_* environment variables are required)");
    }
    if let Some(message) = pinata_jwt_production_error(&pinata_jwt) {
        errors.push(message);
    }
    errors
}

/// `ALLOW_MOCK_AUTH` と本番相当設定の併用を検出する共通情報源。
///
/// `doctor` の `mock_auth_with_production_config` カテゴリと `run()` の起動ゲートが
/// 同じ判定を共有する。OIDC 必須 7 変数の存在・本番相当の `PINATA_JWT`・
/// `JWT_RSA_PRIVATE_KEY_PEM` の存在のいずれかを検出したら固定文言を返す。
/// 値・オリジン・鍵の内容は一切エコーしない。`allow_mock_auth` が偽なら常に `None`。
pub fn mock_auth_with_production_config_error<F>(
    allow_mock_auth: bool,
    lookup: F,
) -> Option<&'static str>
where
    F: Fn(&str) -> Result<String, std::env::VarError>,
{
    const ERROR: &str = "ALLOW_MOCK_AUTH is enabled together with production-like settings; do not deploy this configuration";
    if !allow_mock_auth {
        return None;
    }
    const OIDC_REQUIRED: [&str; 7] = [
        "OIDC_ISSUER",
        "OIDC_CLIENT_ID",
        "OIDC_CLIENT_SECRET",
        "OIDC_REDIRECT_URI",
        "OIDC_AUTHORIZATION_ENDPOINT",
        "OIDC_TOKEN_ENDPOINT",
        "OIDC_JWKS_URI",
    ];
    let oidc_any = OIDC_REQUIRED.iter().any(|name| lookup(name).is_ok());
    // run() / pin_to_ipfs と同じ共通ヘルパで本番相当かを判定する（単一情報源）。
    let pinata_production = pinata_jwt_production_like(common::env::classify(lookup("PINATA_JWT")));
    if oidc_any || pinata_production || lookup("JWT_RSA_PRIVATE_KEY_PEM").is_ok() {
        Some(ERROR)
    } else {
        None
    }
}

/// PINATA_JWT が本番相当の実値かを判定する共通ヘルパ。
///
/// `run()` / `doctor` / `pin_to_ipfs` が同じ `common::env::EnvValue` 分類を共有する。
/// 判定は `pinata_jwt_production_error` へ委譲し、未設定・非 UTF-8・空白のみ・
/// 開発用 `mock_jwt`（前後空白を含む）は「本番用ではない」とみなす（fail-closed）。
/// 値やトークンは保持・出力しない。
pub fn pinata_jwt_production_like(value: common::env::EnvValue) -> bool {
    pinata_jwt_production_error(&value).is_none()
}

/// `PINATA_JWT` を起動時に解決し、本番相当の実トークンのみを `Some` で返す。
///
/// 判定は `pinata_jwt_production_error`（doctor / `production_config_errors` /
/// `pinata_jwt_production_like` と同じ単一情報源）へ委譲する。未設定・非 UTF-8・
/// 空白のみ・開発用 `mock_jwt` は `None`（モック経路）へ倒し、値や生バイトは
/// 一切保持・出力しない。
pub fn resolve_pinata_jwt(value: common::env::EnvValue) -> Option<String> {
    if pinata_jwt_production_error(&value).is_some() {
        return None;
    }
    match value {
        common::env::EnvValue::Utf8(token) => Some(token),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
    }
}

/// `DATABASE_URL` がリモート DSN かを判定する純粋ヘルパ。
///
/// ローカルは `file:` で始まる値とスキーム区切り `://` を含まない値（素のパス）。
/// それ以外（`libsql://` / `https://` / `http://` / `wss://` / `foo://` 等）を
/// リモートとみなす。判定は `starts_with("file:") || !contains("://")` の否定で、
/// `run()` と doctor の FK 検査用 `open_db_for_foreign_key_check()` が
/// 同じ判定を共有する（単一情報源）。値やトークンは保持・出力しない。
pub(crate) fn is_remote_database_url(value: &str) -> bool {
    let is_local = value.starts_with("file:") || !value.contains("://");
    !is_local
}

/// `file:` URL のパス部分が `/` で始まる（絶対パス）かを判定する純粋関数。
pub(crate) fn is_absolute_local_file_url(value: &str) -> bool {
    value
        .strip_prefix("file:")
        .is_some_and(|path| path.starts_with('/'))
}

/// 本番相当（モック認証無効）で `DATABASE_URL` が安全に設定されているかを検証する純粋関数。
///
/// 開発（`allow_mock_auth = true`）では従来どおり `file:local.db` の暗黙既定を許容するため常に `None`。
/// 本番相当では未設定・非 UTF-8・trim 後空・相対 `file:` パス（旧既定の
/// `file:local.db` を含む）・リモート DSN（`libsql://` 等）を固定文言で拒否する（fail-closed）。
/// 生バイトも設定値もトークンも一切エコーしない。
/// 絶対パスの `file:/var/lib/openillustration/local.db` 等は受理する。
pub fn production_database_url_error(
    allow_mock_auth: bool,
    value: common::env::EnvValue,
) -> Option<&'static str> {
    if allow_mock_auth {
        return None;
    }
    match value {
        common::env::EnvValue::Missing => {
            Some("DATABASE_URL is not configured (required in production)")
        }
        common::env::EnvValue::NonUtf8 => Some("DATABASE_URL is not valid UTF-8"),
        common::env::EnvValue::Utf8(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some("DATABASE_URL is empty")
            } else if is_remote_database_url(trimmed) {
                Some("DATABASE_URL remote DSN is not permitted in production")
            } else if !is_absolute_local_file_url(trimmed) {
                // `file:local.db` だけでなく `file:./data.db` 等の相対パスも、
                // 作業ディレクトリ依存で起動結果が変わるため本番では拒否する。
                Some("DATABASE_URL must be an absolute local file path in production")
            } else {
                None
            }
        }
    }
}

/// 本番相当で DB の `file:` パスが symlink だったときの固定文言（パスはエコーしない）。
pub const DATABASE_SYMLINK_REJECTED: &str =
    "DATABASE_URL local file path must not be a symbolic link in production";

/// 本番相当（モック認証無効）で DB のローカルファイルパスが symlink なら起動拒否する。
///
/// 開発（`allow_mock_auth = true`）では従来どおり symlink を許容し `None` を返す。
/// `symlink_metadata` は最終コンポーネントが symlink なら（リンク先が存在しなくても）
/// `file_type().is_symlink()` を真にする。存在しないパスや通常ファイルは受理する。
/// パス・生バイト・設定値は固定文言へ一切含めない。
pub fn production_database_symlink_error(
    allow_mock_auth: bool,
    path: &str,
) -> Option<&'static str> {
    if allow_mock_auth {
        return None;
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Some(DATABASE_SYMLINK_REJECTED),
        _ => None,
    }
}

/// 単一ライター用 `instance.lock` のベースパスを実パスから導出する。
///
/// `canonicalize` により symlink と `..` を解決した実パスを使うため、同一 DB へ
/// 別の symlink 経由で起動しても同じロックファイルを共有できる（開発モック経路でも有効）。
/// canonicalize に失敗した場合は入力パスをそのまま使い、従来の挙動を維持する。
pub(crate) fn database_lock_path(path: &str) -> String {
    let base = std::fs::canonicalize(path)
        .map(|real| real.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());
    format!("{base}.instance.lock")
}

/// DB 接続先の解決エラー。設定値・生バイト・トークンを一切保持しない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseUrlError {
    /// CLI 引数と環境変数の両方が未設定、または空・空白のみ。
    Required,
    /// 環境変数が非 UTF-8（生バイトは保持しない）。
    NotUtf8,
}

impl std::fmt::Display for DatabaseUrlError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const REQUIRED: &str =
            "DATABASE_URL is required: pass --database-url or set DATABASE_URL; no default is used";
        const NOT_UTF8: &str = "DATABASE_URL is not valid UTF-8";
        match self {
            DatabaseUrlError::Required => formatter.write_str(REQUIRED),
            DatabaseUrlError::NotUtf8 => formatter.write_str(NOT_UTF8),
        }
    }
}

/// DB 接続先を解決する共通ヘルパ。
///
/// CLI 引数を環境変数より優先し、空・空白のみは未設定として扱う。非 UTF-8 の
/// 環境変数は未設定へ潰さず [`DatabaseUrlError::NotUtf8`] として拒否する。
/// 両方が未設定なら [`DatabaseUrlError::Required`] を返し、暗黙既定値は使わない。
/// 値も生バイトもトークンも一切エコーしない。
pub fn resolve_database_url(
    cli: Option<String>,
    env: common::env::EnvValue,
) -> Result<String, DatabaseUrlError> {
    let cli = cli.filter(|value| !value.trim().is_empty());
    let env = match env {
        common::env::EnvValue::Utf8(value) if !value.trim().is_empty() => Some(value),
        common::env::EnvValue::Utf8(_) | common::env::EnvValue::Missing => None,
        common::env::EnvValue::NonUtf8 => return Err(DatabaseUrlError::NotUtf8),
    };
    cli.map(|value| value.trim().to_string())
        .or_else(|| env.map(|value| value.trim().to_string()))
        .ok_or(DatabaseUrlError::Required)
}

/// `AUDIT_EXPECT_ROOT` の生値が「小文字または大文字の hex 64 桁」かを判定する純粋ヘルパ。
///
/// ADR-0013 P2: 監査ルートは SHA-256 の 64hex 固定へ厳密化する。前後の空白は trim せず、
/// 1 文字・奇数長・63 桁・65 桁・非 hex・空はすべて拒否する（大小文字の混在は受理）。
/// `doctor` / `production_audit_expect_root_error` / 署名監査 CLI の共有判定として使う。
/// 判定結果だけを返し、値や生バイトは保持・出力しない。
pub fn is_hex_merkle_root(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// 本番相当（モック認証無効）で `AUDIT_EXPECT_ROOT` が必須設定を満たすかを検証する純粋関数。
///
/// 開発（`allow_mock_auth = true`）では従来どおり `None`。本番相当では未設定・非 UTF-8・
/// 不正 hex（空・空白のみ・前後空白付きを含む）を固定文言で拒否する（fail-closed）。
/// doctor の `audit_expect_root` カテゴリと同じ判定を共有し、生値もバイトも一切エコーしない。
pub fn production_audit_expect_root_error(
    allow_mock_auth: bool,
    value: common::env::EnvValue,
) -> Option<&'static str> {
    if allow_mock_auth {
        return None;
    }
    match value {
        common::env::EnvValue::Utf8(raw) if is_hex_merkle_root(&raw) => None,
        _ => Some("AUDIT_EXPECT_ROOT is required in production (a hex Merkle root)"),
    }
}

/// 本番相当（モック認証無効）で `ALLOWED_ORIGINS` が有効な https オリジンを
/// 1 つでも持つかを検証する純粋関数。
///
/// 開発（`allow_mock_auth = true`）では従来どおり `None`。本番相当では未設定・
/// 非 UTF-8・空・全不正（`http://` / userinfo / path / query / loopback / scheme なし /
/// `null` 等）を固定文言で拒否する（fail-closed）。実パーサ `allowed_origins` の
/// 結果をそのまま使い、doctor の `allowed_origins` カテゴリと同じ判定を共有する。
/// オリジン値も生バイトも一切エコーしない。固定文言の `http(s)` は既存契約として維持する。
pub fn production_allowed_origins_error(
    allow_mock_auth: bool,
    value: common::env::EnvValue,
) -> Option<&'static str> {
    const ERROR: &str = "ALLOWED_ORIGINS has no valid http(s) origin (unset, empty, or all entries invalid) while mock auth is disabled; all CORS origins are rejected";
    if allow_mock_auth {
        return None;
    }
    let has_valid_origin = match value {
        common::env::EnvValue::Utf8(raw) => !allowed_origins(Some(&raw), false).is_empty(),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => false,
    };
    if has_valid_origin { None } else { Some(ERROR) }
}

/// 起動時に読む真偽値フラグの受理値を検証する。
/// 未設定は `false`、不正値（受理値外・非 UTF-8）は固定文言で起動拒否（fail-closed）する。
/// per-request で読むフラグもここで検証し、読込側は `Valid(true)` のみ真とする二段構えにする。
pub(crate) fn bool_env_at_startup(name: &str) -> anyhow::Result<bool> {
    // 判定と固定文言は共通ヘルパへ集約する。受理値列挙の文言は
    // common::env::bool_env_result の1箇所にだけ存在し、ここでは変数名を付けるだけ。
    // 受理値外と非 UTF-8 は同じ Invalid。生バイトを保持しないためエコーしない。
    let (flag, invalid_message) = common::env::bool_env_result(
        common::env::bool_env_state(common::env::read_env(name)),
        false,
        false,
    );
    match invalid_message {
        Some(message) => anyhow::bail!("{name} {message}"),
        None => Ok(flag),
    }
}

/// 開発用の既定CORSオリジン。本番では `ALLOWED_ORIGINS` で上書きする。
pub(crate) const DEV_ALLOWED_ORIGINS: [&str; 3] = [
    "http://localhost:8080",
    "http://127.0.0.1:8080",
    "http://[::1]:8080",
];

/// ブラウザの `Origin` は `scheme://host[:port]` 形式で送られる。
/// `null` はどの実オリジンとも完全一致せず、設定ミスとして無視する。
/// scheme のない設定値もどのリクエストにも一致しないため無視する。
pub(crate) fn is_origin_shape(origin: &str) -> bool {
    origin.starts_with("http://") || origin.starts_with("https://")
}

/// 本番相当（mock 無効）で受理するオリジンかを判定する共通ヘルパ。
///
/// `client/src/lib.rs::is_https_non_local_origin` と同じ「https かつオリジンのみ」判定:
/// `https://` で始まり、オリジン区切り（`/` `?` `#` `@`）を含まず、loopback /
/// wildcard 宿主（`127.0.0.1` / `[::1]` / `0.0.0.0` / `localhost`）とその代替表現
/// （`2130706433` / `0x7f000001` / `[::]`）を大小文字無視で含まないこと。
/// `production_allowed_origins_error` と doctor の `allowed_origins`
/// 診断は両者ともこの判定を実パーサ `allowed_origins` 経由で共有する。
/// 値・オリジンは一切エコーしない（戻り値は真偽のみ）。
pub fn is_production_https_origin(origin: &str) -> bool {
    const SCHEME: &str = "https://";
    if !origin.starts_with(SCHEME) {
        return false;
    }
    let authority = &origin[SCHEME.len()..];
    if authority.is_empty()
        || authority
            .bytes()
            .any(|byte| matches!(byte, b'/' | b'?' | b'#' | b'@'))
    {
        return false;
    }
    let lowered = origin.to_ascii_lowercase();
    ![
        "127.0.0.1",
        "[::1]",
        "0.0.0.0",
        "localhost",
        "2130706433",
        "0x7f000001",
        "[::]",
    ]
    .iter()
    .any(|forbidden| lowered.contains(forbidden))
}

/// 起動時警告へ出す ALLOWED_ORIGINS エントリのマスク表現。
/// IPFS 用の `redact_url` と同じ方針で生の設定値をログへ残さず、オリジン値そのものは
/// 出力しない（区分だけを返す）。
pub(crate) fn redact_origin(origin: &str) -> &'static str {
    if origin == "null" {
        "null-origin"
    } else if origin.starts_with("https://") {
        "https-origin"
    } else if origin.starts_with("http://") {
        "http-origin"
    } else {
        "no-scheme-entry"
    }
}

/// Parse the `ALLOWED_ORIGINS` environment value (comma-separated) into
/// header values. Falls back to the local development origins only when
/// `allow_dev_defaults` is true (development mock auth); otherwise unset
/// config rejects all origins (fail-closed). Invalid entries are ignored,
/// and an empty result rejects all origins. Trailing slashes are removed
/// because browsers never send them in `Origin`.
pub fn allowed_origins(env_value: Option<&str>, allow_dev_defaults: bool) -> Vec<HeaderValue> {
    match env_value {
        Some(value) => value
            .split(',')
            .filter_map(|origin| {
                let origin = origin.trim().trim_end_matches('/');
                if origin.is_empty() {
                    return None;
                }
                if !allow_dev_defaults {
                    // 本番相当は https かつオリジンのみ。http / userinfo / path / query /
                    // loopback は共通ヘルパで拒否する（client の判定と同基準）。
                    if !is_production_https_origin(origin) {
                        warn!(
                            "Ignoring ALLOWED_ORIGINS entry that is not an https origin ({}; value redacted)",
                            redact_origin(origin)
                        );
                        return None;
                    }
                } else if !is_origin_shape(origin) {
                    warn!(
                        "Ignoring ALLOWED_ORIGINS entry without an http(s) scheme ({}; value redacted)",
                        redact_origin(origin)
                    );
                    return None;
                }
                match origin.parse::<HeaderValue>() {
                    Ok(parsed) => Some(parsed),
                    Err(_) => {
                        warn!(
                            "Ignoring invalid ALLOWED_ORIGINS entry ({}; value redacted)",
                            redact_origin(origin)
                        );
                        None
                    }
                }
            })
            .collect(),
        None if allow_dev_defaults => DEV_ALLOWED_ORIGINS
            .iter()
            .map(|origin| origin.parse().expect("valid dev origin"))
            .collect(),
        None => {
            warn!(
                "ALLOWED_ORIGINS is not set and mock auth is disabled: all CORS origins are rejected"
            );
            Vec::new()
        }
    }
}

/// HS256 の鍵はハッシュ出力（32バイト）以上の長さを必須とする（RFC 7518 §3.2）。
/// 短い鍵は総当たり・辞書攻撃で偽造トークンを作られるため、起動時に拒否する。
pub fn validate_jwt_secret(secret: &str) -> Result<(), String> {
    jwt::JwtKeys::from_hmac_secret(secret).map(|_| ())
}

/// `JWT_REQUIRE_KID` の解釈は共通 `parse_bool_env` に統一する。
/// 受理値は `1`/`true` と `0`/`false` のみ（trim・小文字化は維持）。
/// 未設定・不正値は `false` を返すが、起動時は `bool_env_at_startup` が不正値を拒否し、
/// doctor も専用カテゴリで警告するため、曖昧な値が黙って有効化されることはない。
pub fn jwt_require_kid_from_env(value: Option<&str>) -> bool {
    value.and_then(common::age::parse_bool_env).unwrap_or(false)
}

/// RS256 選択時に短い `JWT_SECRET` を警告すべきか。
/// ログを捕捉せずに警告条件を検証できるよう、判定だけを純粋関数に切り出す。
pub fn should_warn_short_jwt_secret(secret: Option<&str>) -> bool {
    secret.is_some_and(|secret| jwt::JwtKeys::from_hmac_secret(secret).is_err())
}

/// 環境変数から JWT の署名鍵を選ぶ。
///
/// `JWT_RSA_PRIVATE_KEY_PEM`（PKCS#8 PEM）が設定されていれば RS256、
/// 未設定なら `JWT_SECRET` による HS256 を使う。どちらも無ければ起動しない。
pub fn jwt_keys_from_env(
    rsa_pem: Option<String>,
    secret: Option<String>,
    verification_keys_json: Option<&str>,
    require_kid: bool,
) -> Result<jwt::JwtKeys, String> {
    let mut keys = match (rsa_pem, secret) {
        (Some(pem), Some(secret)) => {
            // RS256 が選択されるため秘密は使われないが、短い値が残っている
            // 設定ミスは警告する（将来 RSA を外したときに弱鍵が露出する）。
            if should_warn_short_jwt_secret(Some(&secret)) {
                warn!(
                    "JWT_SECRET is set but shorter than 32 bytes; it is ignored while JWT_RSA_PRIVATE_KEY_PEM is configured"
                );
            }
            jwt::JwtKeys::from_rsa_private_key_pem(&pem).map_err(|error| {
                format!("JWT_RSA_PRIVATE_KEY_PEM is invalid: {error}; refusing to fall back to JWT_SECRET")
            })?
        }
        (Some(pem), None) => jwt::JwtKeys::from_rsa_private_key_pem(&pem)
            .map_err(|error| format!("JWT_RSA_PRIVATE_KEY_PEM is invalid: {error}"))?,
        (None, Some(secret)) => jwt::JwtKeys::from_hmac_secret(&secret)?,
        (None, None) => {
            return Err(
            "JWT_SECRET must be set (at least 32 random bytes), or JWT_RSA_PRIVATE_KEY_PEM for RS256"
                .to_string(),
        );
        }
    };

    if let Some(json) = verification_keys_json {
        if keys.algorithm_name() != "RS256" {
            return Err("JWT_RSA_VERIFICATION_KEYS is only valid with RS256".to_string());
        }
        let map: HashMap<String, String> = serde_json::from_str(json).map_err(|e| {
            format!("JWT_RSA_VERIFICATION_KEYS must be a kid->PEM JSON object: {e}")
        })?;
        for (kid, pem) in map {
            keys.add_verification_key(&kid, &pem)
                .map_err(|e| format!("JWT_RSA_VERIFICATION_KEYS[{kid}]: {e}"))?;
        }
    }
    if require_kid {
        if keys.algorithm_name() != "RS256" {
            return Err("JWT_REQUIRE_KID is only valid with RS256".to_string());
        }
        keys.set_require_kid(true);
    }
    Ok(keys)
}

/// 既定の IPFS ゲートウェイ。`{cid}` が CID に置換される。
pub(crate) const DEFAULT_IPFS_GATEWAYS: [&str; 3] = [
    "https://ipfs.io/ipfs/{cid}",
    "https://gateway.pinata.cloud/ipfs/{cid}",
    "https://{cid}.ipfs.dweb.link",
];

pub(crate) const DEFAULT_IPFS_TIMEOUT_SECS: u64 = 15;

/// `IPFS_GATEWAYS`（カンマ区切り）を解析する。
/// 未設定時は既定のゲートウェイを使う。空要素、`{cid}` を含まない値、
/// 不正な URL テンプレートは設定ミスとして警告し、無視する。
/// スキームは `https` のみを受理する。`http` は `ALLOW_MOCK_AUTH` が有効な
/// 開発・隔離テスト環境でのみ受理し、本番相当では拒否する（暗号化されない
/// 通信を本番に持ち込まないため）。拒否時は値を出さず警告する。
pub fn ipfs_gateways(env_value: Option<&str>) -> Vec<String> {
    // 本番相当で http を許容しないための判定。真偽値の分類は共通ヘルパに委譲し、
    // 不正値・未設定はすべて「mock 無効」として扱う（fail-closed）。
    // ユニットテストビルドではプロセス環境に依存せず既存の mock 有効ケースの
    // 期待値（http 受理）を維持する（本番バイナリでは cfg!(test) は常に false）。
    let allow_mock_auth = cfg!(test)
        || matches!(
            common::env::bool_env_state(common::env::read_env("ALLOW_MOCK_AUTH")),
            common::env::BoolEnvState::Valid(true)
        );
    match env_value {
        Some(value) => value
            .split(',')
            .map(str::trim)
            .filter(|gateway| !gateway.is_empty())
            .filter(|gateway| {
                if !gateway.contains("{cid}") {
                    warn!(
                        "Ignoring IPFS_GATEWAYS entry without a {{cid}} placeholder (value redacted)"
                    );
                    return false;
                }
                // `{cid}` を有効な CIDv1 に置換して URL として検証する。
                let probe = gateway.replace(
                    "{cid}",
                    "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                );
                match reqwest::Url::parse(&probe) {
                    Ok(url) if url.scheme() == "https" => true,
                    Ok(url) if url.scheme() == "http" && allow_mock_auth => true,
                    _ => {
                        warn!(
                            "Ignoring IPFS_GATEWAYS entry that is not an allowed URL template (https only in production; http requires ALLOW_MOCK_AUTH) (value redacted)"
                        );
                        false
                    }
                }
            })
            .map(str::to_string)
            .collect(),
        None => DEFAULT_IPFS_GATEWAYS
            .iter()
            .map(|gateway| (*gateway).to_string())
            .collect(),
    }
}

/// `OIDC_HTTP_TIMEOUT_SECS` を解析する。未設定・不正値・範囲外は既定の 10 秒。
/// OIDC の token / JWKS 取得が実質無期限にハングするのを防ぐ。
pub fn oidc_http_timeout(env_value: Option<&str>) -> Duration {
    const DEFAULT_SECS: u64 = 10;
    let (min, max) = OIDC_HTTP_TIMEOUT_BOUNDS;

    env_value
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| (min..=max).contains(secs))
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(DEFAULT_SECS))
}

/// `IPFS_TIMEOUT_SECS` を解析する。未設定・0・不正値・上限超過は既定の 15 秒。
/// 上限は、設定ミスでリクエストが実質無期限にハングするのを防ぐ。
pub fn ipfs_timeout(env_value: Option<&str>) -> Duration {
    let (min, max) = IPFS_TIMEOUT_BOUNDS;

    env_value
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| (min..=max).contains(secs))
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_IPFS_TIMEOUT_SECS))
}

/// `IPFS_MAX_ATTEMPTS` を解析する。未設定・不正値・範囲外は既定の 1 回。
/// 上限は、設定ミスで1リクエストが長時間ハングするのを防ぐ。
pub fn ipfs_max_attempts(env_value: Option<&str>) -> usize {
    const DEFAULT: usize = 1;
    let (min, max) = IPFS_MAX_ATTEMPTS_BOUNDS;
    env_value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|attempts| (min..=max).contains(attempts))
        .unwrap_or(DEFAULT)
}

/// `MODERATION_OPERATOR_HASHES` が非 UTF-8 の場合の固定文言。値・生バイトはエコーしない。
/// `read_env` の分類結果を未設定扱い（fail-closed）へ倒し、BAN/UNBAN/UNPIN は全拒否される。
/// `run()` の起動時警告と `doctor` の `production` 診断が同じ文言を共有する。
pub const MODERATION_OPERATORS_NON_UTF8_WARNING: &str = "MODERATION_OPERATOR_HASHES is not valid UTF-8; treating as unset (BAN/UNBAN/UNPIN are all rejected; value redacted)";

/// ADR-0004: カンマ区切りの運用者 user_hash を読み込む。
/// 空要素・重複は除去する。未設定時は空集合とし、特権操作をフェイルクローズする。
pub fn moderation_operators(env_value: Option<&str>) -> HashSet<String> {
    env_value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// グレースフル停止の drain タイムアウト（秒）。範囲外・不正値は既定 30 秒へフォールバック。
pub fn graceful_drain_timeout(env_value: Option<&str>) -> Duration {
    const DEFAULT_SECS: u64 = 30;
    let (min, max) = GRACEFUL_DRAIN_TIMEOUT_BOUNDS;
    env_value
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| (min..=max).contains(secs))
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(DEFAULT_SECS))
}

/// ADR-0013 P4: `REQUEST_TIMEOUT_SECS` を解析する。
/// 未設定・不正値・範囲外は既定 30 秒へフォールバックする（fail-open ではなく安全な既定）。
pub fn request_timeout_secs(env_value: Option<&str>) -> u64 {
    let (min, max) = REQUEST_TIMEOUT_SECS_BOUNDS;
    env_value
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| (min..=max).contains(secs))
        .unwrap_or(DEFAULT_REQUEST_TIMEOUT_SECS)
}

/// ADR-0013 P4: `common::env::EnvValue` をそのまま使える公開ヘルパ。
/// doctor の production 診断からも同じ判定を呼べるようにする（doctor 側の配線は担当外）。
pub fn request_timeout_secs_from_env(value: common::env::EnvValue) -> u64 {
    let (input, _) = numeric_env_value("REQUEST_TIMEOUT_SECS", &value);
    request_timeout_secs(input)
}

/// ADR-0013 P4: リクエストタイムアウトの `Duration` 版。
pub fn request_timeout_duration(env_value: Option<&str>) -> Duration {
    Duration::from_secs(request_timeout_secs(env_value))
}

/// ADR-0004: 自動確定ワーカーの周期（秒）。範囲外・不正値は既定 300 秒へフォールバック。
pub fn moderation_finalize_interval(env_value: Option<&str>) -> Duration {
    const DEFAULT_SECS: u64 = 300;
    let (min, max) = MODERATION_FINALIZE_INTERVAL_BOUNDS;
    env_value
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| (min..=max).contains(secs))
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(DEFAULT_SECS))
}

/// `JPKI_TRUST_ANCHOR` が非 UTF-8 のときの固定文言。値・生バイトはエコーしない。
pub const JPKI_TRUST_ANCHOR_NON_UTF8: &str =
    "JPKI_TRUST_ANCHOR is not valid UTF-8; refusing to start";
/// `JPKI_TRUST_ANCHOR` のファイル読込失敗時の固定文言（パスはエコーしない）。
pub const JPKI_TRUST_ANCHOR_READ_FAILED: &str = "JPKI_TRUST_ANCHOR file cannot be read";

/// `JPKI_TRUST_ANCHOR` を JPKI ルート CA の信頼アンカーへ解決する。
///
/// 値に PEM ブロックが含まれればその内容を、含まれなければ PEM ファイルのパスとして読む。
/// 未設定・空文字は `None` を返し、実証明書経路は fail-closed で証明書を受理しない。
/// 設定されているのに解析できない場合は `Err`（起動拒否）とし、黙って無効化しない。
pub fn load_jpki_trust_anchor(
    env_value: &common::env::EnvValue,
) -> Result<Option<TrustAnchor>, String> {
    let value = match env_value {
        common::env::EnvValue::Missing => return Ok(None),
        common::env::EnvValue::NonUtf8 => return Err(JPKI_TRUST_ANCHOR_NON_UTF8.to_string()),
        common::env::EnvValue::Utf8(value) => value.trim(),
    };
    if value.is_empty() {
        return Ok(None);
    }
    let pem = if value.contains("-----BEGIN CERTIFICATE-----") {
        value.as_bytes().to_vec()
    } else {
        std::fs::read(value).map_err(|_| JPKI_TRUST_ANCHOR_READ_FAILED.to_string())?
    };
    TrustAnchor::from_pem(&pem).map(Some)
}
