use crate::{AppError, AppState};
use axum::http::{HeaderMap, HeaderValue, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    HOST_OIDC_STATE_COOKIE, OIDC_STATE_COOKIE, OIDC_STATE_COOKIE_MAX_AGE, REFRESH_TTL_SECS,
};

/// リフレッシュトークンの SHA-256 ハッシュ。DB にはハッシュのみ保存する。
/// トークン本体は UUIDv4（128bit 乱数）を base64url で表現する。
pub(super) fn hash_refresh_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

/// DB 保存形式（RFC3339）の `expires_at` を時刻として比較し、期限切れを判定する。
///
/// 文字列比較は小数秒の桁数（chrono の `AutoSi` は 0/3/6/9 桁を選ぶ）や
/// タイムゾーン表記の違いで前後が逆転しうるため、パースして比較する。
/// パース失敗時は fail-closed（期限切れ扱い）とする。
pub(crate) fn refresh_token_expired(expires_at: &str, now: DateTime<Utc>) -> bool {
    match DateTime::parse_from_rfc3339(expires_at) {
        Ok(expires_at) => expires_at.with_timezone(&Utc) <= now,
        Err(_) => true,
    }
}

/// 新しいリフレッシュトークンを生成し、呼び出し側のトランザクションへ INSERT する。
///
/// `refresh` では既に確保した `write_lock` と `BEGIN` を保持したまま呼び出す。
/// 別途 `begin_write_tx` を取るとガードの再取得でデッドロックするため、
/// refresh 経路では必ずこのヘルパを使う（コミットは呼び出し側の責務）。
pub(super) async fn issue_refresh_token_in_tx(
    tx: &libsql::Transaction,
    sub: &str,
    family_id: &str,
) -> Result<String, AppError> {
    let token = URL_SAFE_NO_PAD.encode(Uuid::new_v4().as_bytes());
    let token_hash = hash_refresh_token(&token);
    let expires_at = (Utc::now() + Duration::seconds(REFRESH_TTL_SECS)).to_rfc3339();
    tx.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at) VALUES (?, ?, ?, ?)",
        (
            token_hash,
            sub.to_string(),
            family_id.to_string(),
            expires_at,
        ),
    )
    .await?;
    Ok(token)
}

/// 新しいリフレッシュトークンを生成し、専用トランザクションで登録する（callback 用ラッパー）。
///
/// 既存の単発発行経路はこのラッパーを維持する。`refresh` は `write_lock` を
/// 保持したままのため、こちらではなく `issue_refresh_token_in_tx` を使うこと。
pub(super) async fn issue_refresh_token(
    state: &AppState,
    sub: &str,
    family_id: &str,
) -> Result<String, AppError> {
    let (write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    let token = issue_refresh_token_in_tx(&tx, sub, family_id).await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    drop(write_guard);
    Ok(token)
}

/// HttpOnly のリフレッシュトークン Cookie を構築する。
pub(super) fn refresh_cookie(token: &str, secure: bool) -> Result<HeaderValue, AppError> {
    let value = format!(
        // /auth/logout でも Cookie が送られ、ファミリ失効が到達するようにする。
        "refresh_token={token}; HttpOnly; Path=/auth; SameSite=Strict; Max-Age={REFRESH_TTL_SECS}{}",
        if secure { "; Secure" } else { "" }
    );
    HeaderValue::from_str(&value)
        .map_err(|_| AppError::Internal("invalid refresh cookie".to_string()))
}

/// HttpOnly のリフレッシュトークン Cookie を削除する（Max-Age=0）。
///
/// 属性は発行側 `refresh_cookie` と同じ Path/SameSite を使い、`secure` にも
/// 同じ `oidc.config.cookie_secure` を渡す。発行と削除で単一ソースを共有する。
pub fn delete_refresh_cookie(secure: bool) -> Result<HeaderValue, AppError> {
    let value = format!(
        "refresh_token=; Path=/auth; HttpOnly; SameSite=Strict; Max-Age=0{}",
        if secure { "; Secure" } else { "" }
    );
    HeaderValue::from_str(&value)
        .map_err(|_| AppError::Internal("invalid refresh cookie".to_string()))
}

/// state Cookie の名前を `cookie_secure` から選ぶ。
///
/// `__Host-` プレフィックスは Secure 属性・Path=/・Domain なしを要求する。
/// 本番相当（`secure=true`）でのみ採用し、`secure=false`（mock）では
/// `__Host-` を付けない。Secure のない Cookie に `__Host-` を付けると
/// ブラウザが保存を拒否して OIDC フローが壊れるため、常時は使わない。
pub(super) fn state_cookie_name(secure: bool) -> &'static str {
    if secure {
        HOST_OIDC_STATE_COOKIE
    } else {
        OIDC_STATE_COOKIE
    }
}

/// OIDC state の double-submit Cookie を構築する。
///
/// `state` が空文字のときは検証後の削除用（`Max-Age=0`）Cookie になる。
/// Secure 属性は `oidc.config.cookie_secure` に従う。start 時と callback 時で
/// 同じヘルパを通るため、命名と Path は必ず一致する。
pub(super) fn state_cookie(state: &str, secure: bool) -> Result<HeaderValue, AppError> {
    let (value, max_age) = if state.is_empty() {
        ("", 0)
    } else {
        (state, OIDC_STATE_COOKIE_MAX_AGE)
    };
    // `__Host-` Cookie は Path=/ かつ Domain なしが必須。旧名は Path=/auth を維持する。
    let path = if secure { "/" } else { "/auth" };
    let cookie = format!(
        "{}={value}; HttpOnly; Path={path}; SameSite=Lax; Max-Age={max_age}{}",
        state_cookie_name(secure),
        if secure { "; Secure" } else { "" }
    );
    HeaderValue::from_str(&cookie)
        .map_err(|_| AppError::Internal("invalid OIDC state cookie".to_string()))
}

/// `Cookie` ヘッダから state Cookie の値を取り出す。
///
/// 同一名 Cookie が2つ以上ある場合は攻撃の兆候として `None` を返す。
/// `find_map` の先勝ちだと攻撃者値が先に来たときにすり替えられるため、
/// 重複は例外的に検証失敗へつなげる。値は比較のためだけに使い、
/// エラーメッセージには含めない。
pub(super) fn state_from_cookie(headers: &HeaderMap, secure: bool) -> Option<&str> {
    let name = state_cookie_name(secure);
    let mut found: Option<&str> = None;
    for header_value in headers.get_all(header::COOKIE) {
        // デコード不能なヘッダは検証失敗扱い（fail-closed）。
        let Ok(cookies) = header_value.to_str() else {
            return None;
        };
        for part in cookies.split(';') {
            let Some((cookie_name, value)) = part.trim().split_once('=') else {
                continue;
            };
            if cookie_name != name {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(value);
        }
    }
    found
}

/// `Cookie` ヘッダから refresh_token Cookie の値を取り出す。
///
/// `state_from_cookie` と同じ基準で、同一名 Cookie が2つ以上ある場合は
/// 攻撃の兆候として `None` を返す。先勝ちの `find_map` では攻撃者値が
/// 先に来たときにすり替えられるため、重複は検証失敗へつなげる。
/// `get_all` で全ヘッダを走査し、デコード不能なヘッダも fail-closed で
/// `None` にする。値は比較のためだけに使い、エラーには含めない。
///
/// `lib.rs` の logout 経路からも参照するため `pub` にしている。
pub fn refresh_cookie_from_headers(headers: &HeaderMap) -> Option<&str> {
    let mut found: Option<&str> = None;
    for header_value in headers.get_all(header::COOKIE) {
        // デコード不能なヘッダは検証失敗扱い（fail-closed）。
        let Ok(cookies) = header_value.to_str() else {
            return None;
        };
        for part in cookies.split(';') {
            let Some((cookie_name, value)) = part.trim().split_once('=') else {
                continue;
            };
            if cookie_name != "refresh_token" {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(value);
        }
    }
    found
}

/// `/auth/refresh` の Origin 検証。Cookie を読む前に呼ぶ。
///
/// `Origin` は単一ヘッダかつ `ALLOWED_ORIGINS` のいずれかと完全一致でなければ
/// ならない（重複 `Origin` は fail-closed）。`Sec-Fetch-Site` は全ヘッダを走査し、
/// 非 UTF-8 または `cross-site` を含む場合は拒否する（`same-origin` / `same-site` /
/// ヘッダ欠損は許可し、`app.example.com` → `api.example.com` の same-site
/// cross-origin 契約を維持する）。
pub(super) fn refresh_origin_allowed_for(
    allowed_origins: &[HeaderValue],
    headers: &HeaderMap,
) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return false;
    };
    if origins.next().is_some() {
        return false;
    }
    if !allowed_origins.iter().any(|allowed| allowed == origin) {
        return false;
    }
    for value in headers.get_all("sec-fetch-site") {
        let Ok(site) = value.to_str() else {
            return false;
        };
        if site.trim().eq_ignore_ascii_case("cross-site") {
            return false;
        }
    }
    true
}

pub(super) fn refresh_origin_allowed(state: &AppState, headers: &HeaderMap) -> bool {
    refresh_origin_allowed_for(&state.allowed_origins, headers)
}

/// 再認証で不要になった古い失効閾値だけを DB から削除する。
/// 新しい閾値が back-channel logout で登録された場合は残す。
pub(crate) async fn delete_superseded_revocation(
    db: &libsql::Connection,
    sub: &str,
    old_threshold: i64,
) -> Result<(), AppError> {
    let (write_guard, tx) = crate::begin_write_tx(db).await?;
    tx.execute(
        "DELETE FROM revoked_subs WHERE sub = ? AND revoked_at <= ?",
        libsql::params![sub.to_string(), old_threshold],
    )
    .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    drop(write_guard);
    Ok(())
}

/// ファミリ全体を失効させる（盗用検知時）。
pub(crate) async fn revoke_refresh_family(
    state: &AppState,
    family_id: &str,
) -> Result<(), AppError> {
    let (write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    tx.execute(
        "UPDATE refresh_tokens SET used_at = datetime('now') WHERE family_id = ? AND used_at IS NULL",
        [family_id],
    )
    .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    drop(write_guard);
    Ok(())
}

/// 指定 `sub` に紐づく未使用リフレッシュトークンをすべて消費する。
///
/// back-channel logout の `sub` 失効後も古いトークンから refresh できると、
/// 新しい `iat` を付けた JWT で失効閾値を迂回できてしまう。消費状態は DB に
/// 永続化されるため、プロセス再起動後も失効が維持される。
pub(crate) async fn revoke_refresh_tokens_for_sub(
    state: &AppState,
    sub: &str,
) -> Result<(), AppError> {
    let (write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    tx.execute(
        "UPDATE refresh_tokens SET used_at = datetime('now') WHERE sub = ? AND used_at IS NULL",
        [sub],
    )
    .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    drop(write_guard);
    Ok(())
}
