use axum::{
    Json,
    extract::{FromRef, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use common::Claims;
use std::sync::Arc;

use crate::*;

#[derive(thiserror::Error, Debug)]
pub enum AppError {
    #[error("Database error: {0}")]
    Database(#[from] libsql::Error),
    #[error("Internal server error: {0}")]
    Internal(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Unauthorized: {0}")]
    Unauthorized(String),
    #[error("Not found")]
    NotFound,
    #[error("Bad request: {0}")]
    BadRequest(String),
    /// エクスポート等が上限を超えた場合。無制限に Vec 展開せず 413 で拒否する。
    #[error("Payload too large: {0}")]
    PayloadTooLarge(String),
    /// 既存CIDの再アップロード。新規ピンを作っていないため補償 unpin を走らせない。
    #[error("Content already exists")]
    ContentAlreadyExists,
    #[error("Forbidden: {0}")]
    Forbidden(String),
    #[error("Conflict: {0}")]
    Conflict(String),
    #[error("Too many requests: {0}")]
    TooManyRequests(String),
    #[error("Not implemented: {0}")]
    NotImplemented(String),
    /// 上流（IPFS ゲートウェイ等）の応答が完全性検証に失敗した場合。
    /// 認証エラー（401）と混同しないよう、固定文言の 502 として返す。
    #[error("Upstream content failed integrity verification")]
    BadGateway,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            AppError::Database(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                internal_error_body(
                    format!("DB Error: {}", e),
                    injected_expose_internal_errors(),
                ),
            ),
            AppError::Internal(msg) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                internal_error_body(msg, injected_expose_internal_errors()),
            ),
            AppError::Io(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                internal_error_body(
                    format!("IO Error: {}", e),
                    injected_expose_internal_errors(),
                ),
            ),
            AppError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, msg),
            AppError::NotFound => (StatusCode::NOT_FOUND, "Resource not found".to_string()),
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::PayloadTooLarge(msg) => (StatusCode::PAYLOAD_TOO_LARGE, msg),
            AppError::ContentAlreadyExists => (
                StatusCode::BAD_REQUEST,
                "Content already exists".to_string(),
            ),
            AppError::Forbidden(msg) => (StatusCode::FORBIDDEN, msg),
            AppError::Conflict(msg) => (StatusCode::CONFLICT, msg),
            AppError::TooManyRequests(msg) => (StatusCode::TOO_MANY_REQUESTS, msg),
            AppError::NotImplemented(msg) => (StatusCode::NOT_IMPLEMENTED, msg),
            AppError::BadGateway => (
                StatusCode::BAD_GATEWAY,
                "Upstream content failed integrity verification".to_string(),
            ),
        };

        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

// 起動時に解釈して `AppState` へ保持した `EXPOSE_INTERNAL_ERRORS` の注入先。
// リクエストごとに環境変数を読まず、ミドルウェアがこの task-local へ値を流す。
tokio::task_local! {
    pub(crate) static EXPOSE_INTERNAL_ERRORS: bool;
}

/// `IntoResponse` が参照する公開フラグ。ミドルウェア未適用時は安全側の `false`。
/// 環境変数は一切読まない（起動時に解釈した注入値だけを参照する）。
pub(crate) fn injected_expose_internal_errors() -> bool {
    EXPOSE_INTERNAL_ERRORS
        .try_with(|value| *value)
        .unwrap_or(false)
}

/// 500系レスポンスのボディを決定する。詳細は常にログへ出し、公開は注入値にのみ従う。
/// `expose_internal_errors` は起動時に解釈され `AppState` から注入された値である。
pub(crate) fn internal_error_body(details: String, expose_internal_errors: bool) -> String {
    // ミドルウェアが張った task-local から相関 ID を取る。
    // 直接呼び出された場合などスコープ外では ID なしでログする。
    match REQUEST_ID.try_with(|id| *id) {
        Ok(id) => tracing::error!(request_id = %id, "Internal error: {}", details),
        Err(_) => tracing::error!("Internal error: {}", details),
    }
    if expose_internal_errors {
        details
    } else {
        "Internal server error".to_string()
    }
}

/// `AppState` に保持した起動時値をリクエストの task-local へ注入するミドルウェア。
/// ここでは環境変数を読まず、`state.expose_internal_errors` だけを正本とする。
pub(crate) async fn inject_expose_internal_errors(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    EXPOSE_INTERNAL_ERRORS
        .scope(state.expose_internal_errors, next.run(request))
        .await
}

// Newtype wrapper to satisfy Orphan Rules for Axum extractor
pub struct AuthClaims(pub Claims);

impl std::ops::Deref for AuthClaims {
    type Target = Claims;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

// Axum extractor for JWT validation
impl<S> axum::extract::FromRequestParts<S> for AuthClaims
where
    S: Send + Sync,
    Arc<AppState>: axum::extract::FromRef<S>,
{
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let state = Arc::<AppState>::from_ref(state);

        let auth_header = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .ok_or(AppError::Unauthorized(
                "Missing Authorization header".to_string(),
            ))?;

        if !auth_header.starts_with("Bearer ") {
            return Err(AppError::Unauthorized(
                "Invalid Authorization format".to_string(),
            ));
        }

        let token = &auth_header[7..];

        // 許可アルゴリズムは起動時に確定した 1 つだけ。トークンの
        // ヘッダにある `alg` を見て検証方式を切り替えない。
        let token_data = state
            .jwt_keys
            .decode::<Claims>(token)
            .map_err(|e| AppError::Unauthorized(format!("Invalid token: {}", e)))?;

        // R2-REMOTE-REVOKE: 失効判定は DB を正本とする。メモリは positive-only
        // キャッシュ（失効済み sid のみ保持）で、miss 時に必ず DB を照会し、
        // 否定結果はキャッシュしない（他インスタンスの失効を取りこぼさない）。
        if let Some(sid) = &token_data.claims.sid
            && is_session_revoked(&state, sid).await?
        {
            return Err(AppError::Unauthorized("Session revoked".to_string()));
        }

        // sub 閾値も DB の revoked_subs.revoked_at を SELECT して claims.iat と
        // 比較する。メモリ（revoked_subs_before）は読まないため、他インスタンスの
        // BAN / backchannel logout が即時に反映される。DB エラーは fail-closed
        // （AppError::Internal）とし、失効なしとして扱わない。
        if is_sub_revoked(&state.db, &token_data.claims.sub, token_data.claims.iat).await? {
            return Err(AppError::Unauthorized("Session revoked".to_string()));
        }

        Ok(AuthClaims(token_data.claims))
    }
}
