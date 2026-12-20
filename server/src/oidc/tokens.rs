use crate::AppError;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{BACKCHANNEL_LOGOUT_EVENT, OidcConfig, OidcState};

#[derive(Serialize)]
pub struct StartResponse {
    pub authorization_url: String,
    pub state: String,
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    pub code: String,
    pub state: String,
}

#[derive(Deserialize)]
pub(super) struct TokenResponse {
    pub(super) access_token: String,
    pub(super) id_token: String,
}

/// ID トークンのクレーム。すべてのフィールドが検証で使用する。
/// `exp` / `aud` / `nbf` は `jsonwebtoken::Validation`（leeway と validate_nbf）が、
/// それ以外は `verify_id_token` の明示チェックが読む。
#[derive(Debug, Deserialize)]
pub(super) struct IdTokenClaims {
    iss: String,
    #[serde(deserialize_with = "deserialize_audience")]
    pub(super) aud: Vec<String>,
    exp: usize,
    pub(super) iat: usize,
    nbf: Option<usize>,
    pub(super) sub: String,
    pub(super) nonce: Option<String>,
    pub(super) at_hash: Option<String>,
    pub(super) acr: Option<String>,
    pub(super) amr: Option<Vec<String>>,
    pub(super) auth_time: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LogoutTokenClaims {
    iss: String,
    #[serde(deserialize_with = "deserialize_audience")]
    pub(super) aud: Vec<String>,
    exp: usize,
    pub(super) iat: usize,
    /// nbf は任意クレームとして受理する（必須化しない）。
    nbf: Option<usize>,
    pub(super) sub: Option<String>,
    pub(super) sid: Option<String>,
    pub(super) events: serde_json::Value,
    /// Back-channel logout token には nonce を含めてはならない（仕様違反の検知用）。
    /// 型を Value にして、文字列以外の値が入っていても確実に拒否できるようにする。
    pub(super) nonce: Option<serde_json::Value>,
}

#[derive(Deserialize)]
pub struct LogoutTokenRequest {
    pub logout_token: String,
}

fn deserialize_audience<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Audience {
        Single(String),
        Multiple(Vec<String>),
    }

    Ok(match Audience::deserialize(deserializer)? {
        Audience::Single(value) => vec![value],
        Audience::Multiple(values) => values,
    })
}

pub(super) fn random_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(super) fn code_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// OIDC JWKS レスポンスの最大サイズ（1 MiB）。
/// 無制限の `.json()` による OOM / DoS を防ぐため、Content-Length と
/// チャンク読取の双方で上限を強制する。
pub(super) const MAX_JWKS_RESPONSE_BYTES: usize = 1024 * 1024;
/// OIDC トークンエンドポイント応答の最大サイズ（256 KiB）。
pub(super) const MAX_TOKEN_RESPONSE_BYTES: usize = 256 * 1024;

/// 定数時間バイト列比較。長さが異なる場合も早期リターンせず、
/// 短い側の末尾までに加えて長さの差を XOR で畳み込む。
pub(super) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let min_len = a.len().min(b.len());
    for i in 0..min_len {
        diff |= usize::from(a[i] ^ b[i]);
    }
    diff == 0
}

pub(super) fn verify_at_hash(access_token: &str, expected: &str) -> bool {
    let digest = Sha256::digest(access_token.as_bytes());
    let computed = URL_SAFE_NO_PAD.encode(&digest[..16]);
    constant_time_eq(computed.as_bytes(), expected.as_bytes())
}

pub(super) async fn read_bounded_json<T: serde::de::DeserializeOwned>(
    mut response: reqwest::Response,
    max_bytes: usize,
    kind: &str,
) -> Result<T, AppError> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(AppError::Internal(format!(
            "{kind} response exceeded {max_bytes} bytes"
        )));
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(AppError::Internal(format!(
                        "{kind} response exceeded {max_bytes} bytes"
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => {
                return Err(AppError::Internal(format!(
                    "{kind} response read failed: {}",
                    crate::describe_reqwest_error(&e)
                )));
            }
        }
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| AppError::Internal(format!("{kind} decode failed: {e}")))
}

pub(super) async fn fetch_jwks(
    http_client: &reqwest::Client,
    config: &OidcConfig,
) -> Result<JwkSet, AppError> {
    let response = http_client
        .get(&config.jwks_uri)
        .send()
        .await
        .map_err(|e| {
            AppError::Internal(format!(
                "JWKS request failed: {}",
                crate::describe_reqwest_error(&e)
            ))
        })?;
    if !response.status().is_success() {
        return Err(AppError::Internal(
            "JWKS endpoint returned an error".to_string(),
        ));
    }
    read_bounded_json(response, MAX_JWKS_RESPONSE_BYTES, "JWKS").await
}

pub(super) async fn exchange_code(
    http_client: &reqwest::Client,
    config: &OidcConfig,
    code: &str,
    code_verifier: &str,
) -> Result<TokenResponse, AppError> {
    let response = http_client
        .post(&config.token_endpoint)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", config.redirect_uri.as_str()),
            ("client_id", config.client_id.as_str()),
            ("client_secret", config.client_secret.as_str()),
            ("code_verifier", code_verifier),
        ])
        .send()
        .await
        .map_err(|e| {
            AppError::Internal(format!(
                "token request failed: {}",
                crate::describe_reqwest_error(&e)
            ))
        })?;
    if !response.status().is_success() {
        return Err(AppError::Unauthorized(
            "token endpoint rejected the authorization code".to_string(),
        ));
    }
    read_bounded_json(response, MAX_TOKEN_RESPONSE_BYTES, "token response").await
}

pub(super) async fn verification_key(
    http_client: &reqwest::Client,
    oidc: &OidcState,
    kid: &str,
) -> Result<DecodingKey, AppError> {
    let jwks = match oidc.cached_jwks() {
        Some(jwks) => jwks,
        None => {
            let jwks = fetch_jwks(http_client, &oidc.config).await?;
            oidc.store_jwks(jwks.clone());
            jwks
        }
    };

    let jwk = match jwks.find(kid).cloned() {
        Some(jwk) => jwk,
        None => {
            // 鍵ローテーション直後は未知の kid が来るため、一度だけ再取得する。
            let jwks = fetch_jwks(http_client, &oidc.config).await?;
            oidc.store_jwks(jwks.clone());
            jwks.find(kid)
                .cloned()
                .ok_or_else(|| AppError::Unauthorized("unknown signing key".to_string()))?
        }
    };

    DecodingKey::from_jwk(&jwk)
        .map_err(|_| AppError::Unauthorized("invalid signing key".to_string()))
}

pub(super) async fn verify_id_token(
    http_client: &reqwest::Client,
    oidc: &OidcState,
    id_token: &str,
    expected_nonce: &str,
) -> Result<IdTokenClaims, AppError> {
    let header = decode_header(id_token)
        .map_err(|_| AppError::Unauthorized("invalid ID token header".to_string()))?;
    let kid = header
        .kid
        .ok_or_else(|| AppError::Unauthorized("ID token has no kid".to_string()))?;

    let key = verification_key(http_client, oidc, &kid).await?;

    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_issuer(std::slice::from_ref(&oidc.config.issuer));
    validation.set_audience(std::slice::from_ref(&oidc.config.client_id));
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.leeway = oidc.config.clock_skew_secs;
    // R1-19 / ADR-0002: jsonwebtoken 12 の既定は validate_nbf = false のため明示的に有効化する。
    // leeway には OIDC_CLOCK_SKEW_SECS を流用する。nbf は Option であり必須クレームには
    // 含めないため、クレーム欠落時は従来どおり受理される（値がある場合のみ検証される）。
    validation.validate_nbf = true;

    let data = decode::<IdTokenClaims>(id_token, &key, &validation)
        .map_err(|_| AppError::Unauthorized("ID token validation failed".to_string()))?;
    let claims = data.claims;

    // exp / aud / nbf は上の Validation が検証する。ここでも参照して
    // 「全クレームが検証対象」を明示し、dead_code 警告を避ける（挙動は変えない）。
    let _ = (&claims.exp, &claims.aud, claims.nbf);

    let now = Utc::now().timestamp() as usize;
    if claims.iat > now.saturating_add(oidc.config.clock_skew_secs as usize) {
        return Err(AppError::Unauthorized(
            "ID token was issued in the future".to_string(),
        ));
    }
    let nonce_matches = claims
        .nonce
        .as_deref()
        .is_some_and(|actual| constant_time_eq(actual.as_bytes(), expected_nonce.as_bytes()));
    if !nonce_matches {
        return Err(AppError::Unauthorized(
            "ID token nonce mismatch".to_string(),
        ));
    }
    if claims.iss != oidc.config.issuer {
        return Err(AppError::Unauthorized(
            "ID token issuer mismatch".to_string(),
        ));
    }
    // 空／空白のみの sub はすべて sha256("") に集約され、主体分離が崩れる。
    // verified_age 経路と同じ fail-closed 契約で拒否する。
    if claims.sub.trim().is_empty() {
        return Err(AppError::Unauthorized(
            "ID token subject is empty".to_string(),
        ));
    }

    // 保証レベル (acr) と認証方法 (amr) は設定時のみ検証する。
    // 要求値があるのにクレームが欠ける場合は本番有効化しない（fail-closed）。
    let required_acr = oidc
        .config
        .required_acr
        .lock()
        .map_err(|_| AppError::Internal("assurance config is poisoned".to_string()))?;
    if !required_acr.is_empty() {
        let actual = claims.acr.as_deref();
        if !required_acr
            .iter()
            .any(|required| actual == Some(required.as_str()))
        {
            return Err(AppError::Unauthorized(
                "ID token acr does not satisfy the required assurance level".to_string(),
            ));
        }
    }
    drop(required_acr);
    let required_amr = oidc
        .config
        .required_amr
        .lock()
        .map_err(|_| AppError::Internal("assurance config is poisoned".to_string()))?;
    if !required_amr.is_empty() {
        let actual = claims.amr.as_deref().unwrap_or_default();
        if !required_amr
            .iter()
            .all(|required| actual.iter().any(|value| value == required))
        {
            return Err(AppError::Unauthorized(
                "ID token amr does not satisfy the required authentication methods".to_string(),
            ));
        }
    }
    drop(required_amr);

    // 認証からの経過時間 (max_age) を検証する。要求時に auth_time が
    // 欠落している場合は本番有効化しない（fail-closed）。
    let max_age = oidc
        .config
        .max_auth_age_secs
        .lock()
        .map_err(|_| AppError::Internal("assurance config is poisoned".to_string()))?;
    if let Some(max_age_secs) = *max_age {
        let auth_time = claims
            .auth_time
            .ok_or_else(|| AppError::Unauthorized("ID token is missing auth_time".to_string()))?;
        let earliest = now
            .saturating_sub(max_age_secs as usize)
            .saturating_sub(oidc.config.clock_skew_secs as usize);
        if auth_time < earliest
            || auth_time > now.saturating_add(oidc.config.clock_skew_secs as usize)
        {
            return Err(AppError::Unauthorized(
                "ID token auth_time is outside the allowed window".to_string(),
            ));
        }
    }

    Ok(claims)
}

pub(super) async fn verify_logout_token(
    http_client: &reqwest::Client,
    oidc: &OidcState,
    logout_token: &str,
) -> Result<LogoutTokenClaims, AppError> {
    let header = decode_header(logout_token)
        .map_err(|_| AppError::Unauthorized("invalid logout token header".to_string()))?;
    let kid = header
        .kid
        .ok_or_else(|| AppError::Unauthorized("logout token has no kid".to_string()))?;
    let key = verification_key(http_client, oidc, &kid).await?;

    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_issuer(std::slice::from_ref(&oidc.config.issuer));
    validation.set_audience(std::slice::from_ref(&oidc.config.client_id));
    validation.set_required_spec_claims(&["exp", "iss", "aud"]);
    validation.leeway = oidc.config.clock_skew_secs;
    // nbf が付いている場合は有効開始時刻として検証する（欠落は受理）。
    validation.validate_nbf = true;

    let data = decode::<LogoutTokenClaims>(logout_token, &key, &validation)
        .map_err(|_| AppError::Unauthorized("logout token validation failed".to_string()))?;
    let claims = data.claims;

    // nbf / iss / aud / exp は Validation が検証し、必須化せずに欠落を受理するため、
    // 構造体側の dead_code 解析を明示的に回避する（値自体は使わない）。
    let _ = (&claims.nbf, &claims.iss, &claims.aud, claims.exp);

    let now = Utc::now().timestamp() as usize;
    if claims.iat > now.saturating_add(oidc.config.clock_skew_secs as usize) {
        return Err(AppError::Unauthorized(
            "logout token iat is in the future".to_string(),
        ));
    }

    // 仕様では events の値は空 object でなければならない。
    // キーの存在だけを見ると {"...": {"foo": "bar"}} のような不正な値を通してしまう。
    if !claims
        .events
        .get(BACKCHANNEL_LOGOUT_EVENT)
        .and_then(serde_json::Value::as_object)
        .is_some_and(|event| event.is_empty())
    {
        return Err(AppError::Unauthorized(
            "logout token has an invalid backchannel event".to_string(),
        ));
    }
    // 署名済みトークンなので、nonce の混入は改ざんではなく発行側の仕様違反として拒否する。
    if claims.nonce.is_some() {
        return Err(AppError::Unauthorized(
            "logout token must not contain a nonce".to_string(),
        ));
    }
    // OIDC Back-Channel Logout 仕様では sub は任意クレーム（sid のみでも可）だが、
    // 本システムのリフレッシュ失効は revoked_subs の sub に依存している。
    // sid のみを受理すると refresh から新しいセッションが発行され、
    // ログアウトしたはずのセッションが復活するため、fail-closed で sub を必須化する。
    match claims.sub.as_deref() {
        Some(sub) if !sub.trim().is_empty() => {}
        _ => {
            return Err(AppError::Unauthorized(
                "logout token requires a non-empty sub".to_string(),
            ));
        }
    }

    Ok(claims)
}
