//! Digital Agency OIDC authentication (ADR-0002).
//!
//! The BFF starts an authorization code + PKCE flow, keeps `state`, `nonce`,
//! and `code_verifier` server-side, and consumes them once at the callback.
//! ID tokens are verified against the provider's JWKS with ES256.

use std::time::Duration as StdDuration;

mod config;
mod handlers;
mod session;
mod state;
mod tokens;

#[cfg(test)]
mod tests;

pub use config::{
    OidcConfig, OidcConfigValidation, is_valid_oidc_endpoint, validate_oidc_config_with,
};
pub use handlers::{backchannel_logout, callback, refresh, start};
#[cfg(test)]
pub(crate) use session::refresh_token_expired;
pub use session::{delete_refresh_cookie, refresh_cookie_from_headers};
pub(crate) use session::{
    delete_superseded_revocation, revoke_refresh_family, revoke_refresh_tokens_for_sub,
};
pub use state::OidcState;
pub(crate) use state::PendingAuth;
pub use tokens::{CallbackQuery, LogoutTokenRequest, StartResponse};

pub(super) const PENDING_TTL: StdDuration = StdDuration::from_secs(10 * 60);
/// ログイン CSRF 対策の double-submit に使う Cookie 名と有効期限。
/// `secure=false`（mock）はこの名前を維持する。
pub(super) const OIDC_STATE_COOKIE: &str = "oidc_state";
/// `__Host-` プレフィックスは Secure / Path=/ / Domain なしが必須。
pub(super) const HOST_OIDC_STATE_COOKIE: &str = "__Host-oidc_state";
pub(super) const OIDC_STATE_COOKIE_MAX_AGE: i64 = 10 * 60;
/// 未完了の OIDC 認証（`pending`）の保持上限。
/// 認証開始は未認証で呼べるため、上限を設けないと TTL 到期までエントリが
/// 際限なく溜まりメモリを圧迫する（R1-23）。
pub(crate) const MAX_PENDING_AUTH: usize = 1024;
pub(super) const JWKS_TTL: StdDuration = StdDuration::from_secs(5 * 60);
pub(crate) const SESSION_TTL_SECS: i64 = 24 * 60 * 60;
/// OIDC_CLOCK_SKEW_SECS の許容範囲（秒）。
/// 0 や極端に大きな値は exp / nbf / auth_time 検証を実質的に無効化するため、
/// 範囲外の設定は既定値へフォールバックする（fail-closed）。
pub const CLOCK_SKEW_MIN_SECS: u64 = 1;
pub const CLOCK_SKEW_MAX_SECS: u64 = 300;
pub const DEFAULT_CLOCK_SKEW_SECS: u64 = 60;
/// OIDC_MAX_AUTH_AGE_SECS の上限（30日）。これを超える値は auth_time / max_age
/// 検証の実効性が失われるため、上限超過は起動拒否（fail-closed）にする。
pub const MAX_AUTH_AGE_MAX_SECS: u64 = 2_592_000;
/// リフレッシュトークンの有効期間（30日）。
pub(super) const REFRESH_TTL_SECS: i64 = 30 * 24 * 60 * 60;
/// OIDC Back-Channel Logout の events クレームに必須のキー。
pub(super) const BACKCHANNEL_LOGOUT_EVENT: &str =
    "http://schemas.openid.net/event/backchannel-logout";
