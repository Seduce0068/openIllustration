use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{
    CLOCK_SKEW_MAX_SECS, CLOCK_SKEW_MIN_SECS, DEFAULT_CLOCK_SKEW_SECS, MAX_AUTH_AGE_MAX_SECS,
};

fn is_localhost_domain(host: &str) -> bool {
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    normalized == "localhost" || normalized.ends_with(".localhost")
}

fn parse_url_host_ip(host: &str) -> Option<IpAddr> {
    if let Some(bracketed) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return bracketed.parse::<Ipv6Addr>().ok().map(IpAddr::V6);
    }
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return Some(IpAddr::V4(v4));
    }
    host.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
}

/// SSRF 対策: OIDC エンドポイントは https のみ受け付ける。
///
/// 開発用の mock 認証が明示的に有効な場合だけ localhost / ループバックの http を許容し、
/// 本番相当では http / 不正文字列 / 非グローバル IP（プライベート・ループバック・
/// リンクローカル・IMDS・CGNAT・ULA・IPv4-mapped/compatible・NAT64/6to4 等）および
/// `localhost` / `*.localhost` ドメインを拒否する（fail-closed）。
/// userinfo（`user@` / `user:pass@`）を含む URL も、秘密情報の混入と
/// なりすましリスクがあるため常に拒否する（`username()` が空かつ
/// `password()` が None を必須化）。
/// 戻り値は真偽のみで、判定対象の値は保持・露出しない。
/// `validate_oidc_config_with` 経由で `from_env_with` と `doctor` が同じ判定を共有する。
pub fn is_valid_oidc_endpoint(value: &str, allow_mock_auth: bool) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    // userinfo 成分がある場合はスキームに関係なく拒否する。
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str().filter(|h| !h.is_empty()) else {
        return false;
    };

    if url.scheme() == "https" {
        if let Some(ip) = parse_url_host_ip(host) {
            return crate::network::is_allowed_outbound_ip(ip, allow_mock_auth);
        }
        allow_mock_auth || !is_localhost_domain(host)
    } else if url.scheme() == "http" && allow_mock_auth {
        if let Some(ip) = parse_url_host_ip(host) {
            return crate::network::is_loopback_ip(ip);
        }
        is_localhost_domain(host)
    } else {
        false
    }
}

// 起動拒否相当の固定文言。設定値は一切含めず、doctor の警告文と完全一致させる。
// スキーム違反に加え userinfo 含有も同じ固定文言で拒否する（doctor の
// `oidc_endpoint_urls` カテゴリが同じ文言を警告化するため、文言は変更しない）。
const OIDC_ENDPOINT_URL_ERROR: &str = "OIDC endpoints must be https (http is allowed only for localhost when ALLOW_MOCK_AUTH is enabled)";
const OIDC_EMPTY_VALUE_ERROR: &str = "OIDC configuration values must not be empty";
/// 必須値が非 UTF-8 のときの固定文言。生バイト（`OsString`）は保持・エコーしない。
const OIDC_NON_UTF8_ERROR: &str = "OIDC configuration values must be valid UTF-8";
const OIDC_MAX_AUTH_AGE_GREATER_ERROR: &str = "OIDC_MAX_AUTH_AGE_SECS must be greater than 0";
const OIDC_MAX_AUTH_AGE_POSITIVE_ERROR: &str = "OIDC_MAX_AUTH_AGE_SECS must be a positive integer";
/// 上限超過の固定文言。上限値（定数）は示しても設定値は一切エコーしない。
const OIDC_MAX_AUTH_AGE_TOO_LARGE_ERROR: &str =
    "OIDC_MAX_AUTH_AGE_SECS must not exceed 2592000 seconds (30 days)";
/// 真偽値フラグは `common::age::parse_bool_env` の受理値のみ。不正値は値をエコーしない。
const ALLOW_MOCK_AUTH_BOOL_ERROR: &str = "ALLOW_MOCK_AUTH must be one of 1/true/0/false";
const OIDC_COOKIE_SECURE_BOOL_ERROR: &str = "OIDC_COOKIE_SECURE must be one of 1/true/0/false";

/// OIDC 設定の検証結果。秘密情報（`client_secret`）と `OidcState` は一切含めない。
///
/// `from_env_with`（起動時 fail-closed）と `doctor`（設定診断）が同じ判定を共有するための
/// 非秘密の値だけを保持する。ハードエラーは固定文言のみで、設定値はエコーしない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfigValidation {
    /// 必須 7 変数がすべて存在し、trim 後に非空か。本番必須設定の判定へ渡す。
    pub required_present: bool,
    /// 必須 7 変数がすべて設定されているか（空文字でも設定あり）。`Ok(None)` の判定に使う。
    pub enabled: bool,
    /// `OIDC_COOKIE_SECURE` の実効値（未設定時は true / fail-closed）。
    pub cookie_secure: bool,
    /// `OIDC_CLOCK_SKEW_SECS` の実効値（範囲外・不正値は既定値）。
    pub clock_skew_secs: u64,
    /// `OIDC_MAX_AUTH_AGE_SECS` の解析値。不正値は None（理由は hard_errors）。
    pub max_auth_age_secs: Option<u64>,
    /// (OIDC_REQUIRED_ACR に有効要素があるか, OIDC_REQUIRED_AMR に有効要素があるか)。
    pub acr_amr_present: (bool, bool),
    /// 起動拒否相当の理由（固定文言のみ）。本番警告へは流さない。
    pub hard_errors: Vec<&'static str>,
}

/// 環境変数の読み取りを注入して OIDC 設定を検証する共通バリデータ。
///
/// `from_env_with` と `doctor` の双方から呼ばれ、必須変数・URL・空値・cookie_secure・
/// clock_skew・max_auth_age・acr/amr の判定を一箇所へ集約する。戻り値には秘密情報を
/// 含めないため、doctor へ `OidcState` や `client_secret` を渡す必要はない。
///
/// `lookup` は `std::env::var` と同じ Result 契約で受け取る。`NotPresent`（未設定）と
/// `NotUnicode`（値はあるが非 UTF-8）を区別し、後者は「未設定」ではなく不正値として
/// 起動拒否・doctor 警告の対象にする（生バイトは一切保持・露出しない）。
pub fn validate_oidc_config_with<F>(lookup: F) -> OidcConfigValidation
where
    F: Fn(&str) -> Result<String, std::env::VarError>,
{
    const REQUIRED: [&str; 7] = [
        "OIDC_ISSUER",
        "OIDC_CLIENT_ID",
        "OIDC_CLIENT_SECRET",
        "OIDC_REDIRECT_URI",
        "OIDC_AUTHORIZATION_ENDPOINT",
        "OIDC_TOKEN_ENDPOINT",
        "OIDC_JWKS_URI",
    ];
    const ENDPOINTS: [&str; 5] = [
        "OIDC_ISSUER",
        "OIDC_REDIRECT_URI",
        "OIDC_AUTHORIZATION_ENDPOINT",
        "OIDC_TOKEN_ENDPOINT",
        "OIDC_JWKS_URI",
    ];

    let required: Vec<Result<String, std::env::VarError>> =
        REQUIRED.iter().map(|name| lookup(name)).collect();
    // 未設定（NotPresent）だけが「存在しない」を意味する。非 UTF-8 は値が存在するので
    // enabled を真にし、hard_errors 側で起動拒否へつなぐ（「未設定」扱いにしない）。
    let enabled = required
        .iter()
        .all(|value| !matches!(value, Err(std::env::VarError::NotPresent)));
    let non_utf8 = required
        .iter()
        .any(|value| matches!(value, Err(std::env::VarError::NotUnicode(_))));
    let required_present = enabled
        && required
            .iter()
            .all(|value| value.as_ref().is_ok_and(|value| !value.trim().is_empty()));
    let mut hard_errors = Vec::new();
    if non_utf8 {
        hard_errors.push(OIDC_NON_UTF8_ERROR);
    }
    // 真偽値は共通 parse_bool_env（1/true と 0/false のみ）に統一する。
    // 不正値・非 UTF-8 は fail-closed で false とし、起動拒否理由を hard_errors へ積む。
    let allow_mock_auth = match lookup("ALLOW_MOCK_AUTH") {
        Ok(value) => match common::age::parse_bool_env(&value) {
            Some(parsed) => parsed,
            None => {
                hard_errors.push(ALLOW_MOCK_AUTH_BOOL_ERROR);
                false
            }
        },
        // 未設定・非 UTF-8 は共に mock 無効（fail-closed）。生バイトは見ない。
        Err(_) => false,
    };

    if enabled {
        // SSRF 対策は is_valid_oidc_endpoint に集約する（必須変数が揃ったときだけ検証）。
        // 非 UTF-8 は上でハードエラー化済みなので、ここではデコードできた値だけを検証する。
        if ENDPOINTS
            .iter()
            .filter_map(|name| lookup(name).ok())
            .any(|value| !is_valid_oidc_endpoint(&value, allow_mock_auth))
        {
            hard_errors.push(OIDC_ENDPOINT_URL_ERROR);
        }
        // 必須 7 変数は Ok でも trim 後に空文字なら設定ミスとして起動を拒否する。
        // URL 検証の空文字は上で先に拒否されるが、配列は全 7 変数を含む。
        if required
            .iter()
            .any(|value| value.as_ref().is_ok_and(|value| value.trim().is_empty()))
        {
            hard_errors.push(OIDC_EMPTY_VALUE_ERROR);
        }
    }

    // 未設定は true（fail-closed）。不正値も Secure を外さず true とし、
    // 起動拒否理由を hard_errors へ積む（値はエコーしない）。
    let cookie_secure = match lookup("OIDC_COOKIE_SECURE") {
        Ok(value) => match common::age::parse_bool_env(&value) {
            Some(parsed) => parsed,
            None => {
                hard_errors.push(OIDC_COOKIE_SECURE_BOOL_ERROR);
                true
            }
        },
        Err(_) => true,
    };
    let clock_skew_secs = lookup("OIDC_CLOCK_SKEW_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| (CLOCK_SKEW_MIN_SECS..=CLOCK_SKEW_MAX_SECS).contains(seconds))
        .unwrap_or(DEFAULT_CLOCK_SKEW_SECS);
    // 保証レベル強制（acr/amr/scopes）の非 UTF-8 は「未設定」へ倒さず起動拒否する。
    // そうしないと設定のエンコーディ不具合だけでトークンの保証レベル検査が黙って無効化される。
    for name in [
        "OIDC_REQUIRED_ACR",
        "OIDC_REQUIRED_AMR",
        "OIDC_SCOPES",
        "OIDC_CLOCK_SKEW_SECS",
    ] {
        if matches!(
            common::env::classify(lookup(name)),
            common::env::EnvValue::NonUtf8
        ) {
            hard_errors.push(OIDC_NON_UTF8_ERROR);
        }
    }
    let split_present = |name: &str| {
        lookup(name)
            .ok()
            .map(|value| value.split(',').any(|entry| !entry.trim().is_empty()))
            .unwrap_or(false)
    };
    let acr_amr_present = (
        split_present("OIDC_REQUIRED_ACR"),
        split_present("OIDC_REQUIRED_AMR"),
    );
    let max_auth_age_secs = match lookup("OIDC_MAX_AUTH_AGE_SECS") {
        // 非 UTF-8 は「未設定」ではなく不正値として起動拒否する（auth_time/max_age
        // 検証が黙って無効化される fail-open を防ぐ）。
        Err(std::env::VarError::NotUnicode(_)) => {
            hard_errors.push(OIDC_NON_UTF8_ERROR);
            None
        }
        Err(std::env::VarError::NotPresent) => None,
        Ok(value) => match value.parse::<u64>() {
            Ok(0) => {
                hard_errors.push(OIDC_MAX_AUTH_AGE_GREATER_ERROR);
                None
            }
            // 上限超過も 0 / 非数値と同じく起動拒否（fail-closed）。上限を超える
            // max_age は auth_time 検証を実質的に無効化するため、丸めずに拒否する。
            // 固定文言のみを積み、設定値はエコーしない。
            Ok(seconds) if seconds > MAX_AUTH_AGE_MAX_SECS => {
                hard_errors.push(OIDC_MAX_AUTH_AGE_TOO_LARGE_ERROR);
                None
            }
            Ok(seconds) => Some(seconds),
            // 負数・非数値・オーバーフローはすべて Err（起動拒否）。
            Err(_) => {
                hard_errors.push(OIDC_MAX_AUTH_AGE_POSITIVE_ERROR);
                None
            }
        },
    };

    OidcConfigValidation {
        required_present,
        enabled,
        cookie_secure,
        clock_skew_secs,
        max_auth_age_secs,
        acr_amr_present,
        hard_errors,
    }
}

#[derive(Clone)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    pub scopes: String,
    pub cookie_secure: bool,
    pub clock_skew_secs: u64,
    /// 要求する保証レベル（acr）。未指定なら検証しない（開発用）。
    pub required_acr: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// 要求する認証方法（amr）。未指定なら検証しない（開発用）。
    pub required_amr: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// 認証からの最大経過時間（秒）。設定時は認証要求に max_age を付与し、
    /// ID トークンの auth_time を検証する（未設定なら検証しない）。
    pub max_auth_age_secs: std::sync::Arc<std::sync::Mutex<Option<u64>>>,
}
