use crate::{AppError, AppState, Claims, VerifyResponse, ensure_user_not_banned};
use axum::{
    Json,
    extract::{Form, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{Duration, Utc};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Instant};
use uuid::Uuid;

use super::{
    CallbackQuery, LogoutTokenRequest, PendingAuth, SESSION_TTL_SECS, StartResponse,
    session::{
        hash_refresh_token, issue_refresh_token, issue_refresh_token_in_tx, refresh_cookie,
        refresh_cookie_from_headers, refresh_origin_allowed, refresh_token_expired,
        revoke_refresh_family, revoke_refresh_tokens_for_sub, state_cookie, state_from_cookie,
    },
    tokens::{
        code_challenge, constant_time_eq, exchange_code, random_token, verify_at_hash,
        verify_id_token, verify_logout_token,
    },
};

pub async fn start(State(state): State<Arc<AppState>>) -> Result<Response, AppError> {
    let oidc = state
        .oidc
        .as_ref()
        .ok_or_else(|| AppError::NotImplemented("OIDC is not configured".to_string()))?;

    let auth_state = random_token();
    let nonce = random_token();
    let code_verifier = random_token();
    let challenge = code_challenge(&code_verifier);

    oidc.register_pending(
        auth_state.clone(),
        PendingAuth {
            nonce: nonce.clone(),
            code_verifier,
            created_at: Instant::now(),
        },
    )?;

    let mut url = reqwest::Url::parse(&oidc.config.authorization_endpoint)
        .map_err(|_| AppError::Internal("invalid authorization endpoint".to_string()))?;
    let max_age = oidc
        .config
        .max_auth_age_secs
        .lock()
        .map_err(|_| AppError::Internal("assurance config is poisoned".to_string()))?;
    if let Some(max_age_secs) = *max_age {
        url.query_pairs_mut()
            .append_pair("max_age", &max_age_secs.to_string());
    }
    drop(max_age);
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &oidc.config.client_id)
        .append_pair("redirect_uri", &oidc.config.redirect_uri)
        .append_pair("scope", &oidc.config.scopes)
        .append_pair("state", &auth_state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");

    // ログイン CSRF 対策: 生成した state を Cookie にも入れ、callback で
    // query と突き合わせる（double-submit）。JSON 本体は従来どおり返す。
    let cookie = state_cookie(&auth_state, oidc.config.cookie_secure)?;
    let mut response = Json(StartResponse {
        authorization_url: url.to_string(),
        state: auth_state,
    })
    .into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    Ok(response)
}

/// OIDC 主体の「署名鍵未登録」プレースホルダ（subject 由来の決定論的バイト列）。
/// OIDC は認証のみを提供し署名鍵を配布しないため、`public_key_der` を NULL の
/// まま残すと下流の署名検証が NULL デコードで 500 になる。初回登録時にこの
/// 値を保存して署名鍵未登録を明示する（下流は固定文言の 403/501 で扱う）。
/// 実鍵を登録済みの主体は上書きしない（呼び出し側の `WHERE ... IS NULL`）。
const OIDC_SIGNATURE_FREE_DER_PREFIX: &[u8] = b"oidc-no-signing-key:";

fn oidc_placeholder_public_key(user_hash: &str) -> Vec<u8> {
    let mut marker = OIDC_SIGNATURE_FREE_DER_PREFIX.to_vec();
    marker.extend_from_slice(&Sha256::digest(user_hash.as_bytes()));
    marker
}

pub async fn callback(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Result<Response, AppError> {
    let oidc = state
        .oidc
        .as_ref()
        .ok_or_else(|| AppError::NotImplemented("OIDC is not configured".to_string()))?;

    // R1-17: 年齢ゲートの設定チェックは全セッション発行経路で共通化する。
    // 信頼属性必須モード／明示設定必須モードでは、OIDC 経路に検証済み年齢属性が
    // 無いため fail-closed で拒否する（数値判定は auth_verify に委ねる）。
    crate::ensure_age_policy_configured(&state.age_policy)?;

    // DEC-01: 署名付き年齢属性 adapter の境界を設定ゲート直後に配線する。
    // 実証明書／検証済み属性の入力経路は未接続のため、信頼属性必須モードでは
    // ここで fail closed（上記と同じ 403）。既定の自己申告モードでは no-op。
    // 認可フロー（state / PKCE / ID トークン検証）は変更しない。
    crate::verified_age::verify_oidc_age_binding(&state.age_policy)?;

    // ログイン CSRF（state すり替え）対策: Cookie の state と query の state を
    // 比較し、一致しなければ値をエコーせずに拒否する。take_pending より前で
    // 検証し、pending を消費させない。
    let cookie_state = state_from_cookie(&headers, oidc.config.cookie_secure)
        .ok_or_else(|| AppError::Unauthorized("OIDC state mismatch".to_string()))?;
    if !constant_time_eq(cookie_state.as_bytes(), query.state.as_bytes()) {
        return Err(AppError::Unauthorized("OIDC state mismatch".to_string()));
    }

    let pending = oidc.take_pending(&query.state)?;
    let token = exchange_code(
        &state.http_client,
        &oidc.config,
        &query.code,
        &pending.code_verifier,
    )
    .await?;
    let id_claims =
        verify_id_token(&state.http_client, oidc, &token.id_token, &pending.nonce).await?;

    let at_hash = id_claims
        .at_hash
        .as_deref()
        .ok_or_else(|| AppError::Unauthorized("ID token has no at_hash".to_string()))?;
    if !verify_at_hash(&token.access_token, at_hash) {
        return Err(AppError::Unauthorized("at_hash mismatch".to_string()));
    }

    let user_hash = id_claims.sub;
    // BAN 済み subject にはセッションを発行しない。INSERT / JWT 発行の前に
    // refresh と同じ共通ゲートで拒否する（年齢ゲートの呼び出し順は変更しない）。
    crate::ensure_user_not_banned(&state.db, &user_hash).await?;
    // 外部 HTTP（token exchange / JWKS 検証）はすべて上述で完了している。
    // 書き込みだけを write_lock 配下の tx で行い、HTTP 待ちでロックを保持しない。
    let (write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    // BAN 原子化: 事前チェックから tx 取得の間で BAN がコミットされても
    // セッションを発行しないよう、write_lock 保持下の tx 内で
    // users.is_banned / ban_until を再読し、有効 BAN なら rollback して 403。
    // 判定述語は auth_verify / ensure_user_not_banned と同じ（期限切れ BAN は
    // 通過、NULL は無期限継続）。コミットはこの再読が通った後だけに行う。
    let mut ban_rows = tx
        .query(
            "SELECT 1 FROM users
             WHERE user_hash = ?
               AND is_banned = TRUE
               AND (ban_until IS NULL OR ban_until > datetime('now'))",
            [user_hash.clone()],
        )
        .await?;
    if ban_rows.next().await?.is_some() {
        drop(ban_rows);
        drop(tx); // 明示 commit せず rollback して BAN 決定を漏らさない。
        drop(write_guard);
        return Err(AppError::Forbidden("User is banned".to_string()));
    }
    drop(ban_rows);
    // OIDC は署名鍵を配布しないため、初回登録で public_key_der を NULL にすると
    // 下流の署名検証が NULL デコードで 500 になる。subject 由来のプレースホルダ
    // を保存して署名鍵未登録を明示する。既に実鍵が登録済みの場合は上書きしない。
    tx.execute(
        "INSERT INTO users (user_hash, public_key_der) VALUES (?, ?)
         ON CONFLICT(user_hash) DO UPDATE SET public_key_der = excluded.public_key_der
         WHERE users.public_key_der IS NULL",
        (user_hash.clone(), oidc_placeholder_public_key(&user_hash)),
    )
    .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    // 後続の delete / refresh token 発行も同じロックを取るため明示解放する。
    drop(write_guard);

    let now = Utc::now();
    let now_ts = now.timestamp() as usize;
    let expiration = now
        .checked_add_signed(Duration::seconds(SESSION_TTL_SECS))
        .expect("valid timestamp")
        .timestamp() as usize;
    // ADR-0013 P4: DB 正本から iat と旧閾値を読む（他インスタンスの失効も反映）。
    // 発行前に閾値を消さない契約は維持（署名失敗時に旧 JWT が復活しないように）。
    let (iat, old_threshold) = crate::issued_iat_from_db(&state.db, &user_hash, now_ts).await?;
    let session_claims = Claims {
        sub: user_hash.clone(),
        exp: expiration,
        sid: Some(Uuid::new_v4().to_string()),
        iat: Some(iat),
    };
    let session_token = jsonwebtoken::encode(
        &state.jwt_keys.header(),
        &session_claims,
        state.jwt_keys.encoding_key(),
    )
    .map_err(|e| AppError::Internal(format!("JWT generation failed: {e}")))?;

    let family_id = Uuid::new_v4().to_string();
    let refresh_token = issue_refresh_token(&state, &user_hash, &family_id).await?;

    // JWT と refresh token の発行が両方完了してから旧閾値を削除する。
    // 発行が失敗した場合はここへ到達せず、旧 JWT の失効が維持される（R2-AUTH item1）。
    // ADR-0013 P4: 削除失敗は 500 ではなく警告＋メトリクスへ格下げ、
    // 発行済みの VerifyResponse をそのまま返す（旧閾値は残る）。
    if let Err(error) = crate::clear_superseded_revocation(&state, &user_hash, old_threshold).await
    {
        crate::note_revocation_clear_failure(&state, &error);
    }

    // R2-SESSION-COOKIE: session JWT は応答本文（VerifyResponse.token）のみで搬送し、
    // session Cookie は発行しない。SET_COOKIE は refresh と state 削除の2本だけ。
    let mut response = Json(VerifyResponse {
        authorized: true,
        user_hash: Some(user_hash),
        token: Some(session_token),
    })
    .into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        refresh_cookie(&refresh_token, oidc.config.cookie_secure)?,
    );
    // 検証に成功した state Cookie は使い捨てなので削除する。
    response.headers_mut().append(
        header::SET_COOKIE,
        state_cookie("", oidc.config.cookie_secure)?,
    );
    Ok(response)
}

/// リフレッシュトークンを回転させ、新しいセッション JWT とリフレッシュトークンを発行する。
/// 既に使用済みのトークンが再提示された場合は盗用とみなし、ファミリ全体を失効する。
pub async fn refresh(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    // R1-17: refresh も callback と同じ共通ゲートを通し、年齢判定を迂回できないようにする。
    crate::ensure_age_policy_configured(&state.age_policy)?;
    // R2-REFRESH-ORIGIN: Cookie を読む前に Origin を完全一致で検証する。
    if !refresh_origin_allowed(&state, &headers) {
        return Err(AppError::Unauthorized(
            "refresh origin is not allowed".to_string(),
        ));
    }
    let token = refresh_cookie_from_headers(&headers)
        .ok_or_else(|| AppError::Unauthorized("refresh token is missing".to_string()))?;

    let token_hash = hash_refresh_token(token);
    let row = {
        let mut rows = state
            .db
            .query(
                "SELECT sub, family_id, expires_at, used_at FROM refresh_tokens WHERE token_hash = ?",
                [token_hash.clone()],
            )
            .await?;
        rows.next()
            .await?
            .map(
                |row| -> Result<(String, String, String, Option<String>), AppError> {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                },
            )
            .transpose()?
    };
    let (sub, family_id, expires_at, used_at) =
        row.ok_or_else(|| AppError::Unauthorized("unknown refresh token".to_string()))?;

    if used_at.is_some() {
        // 盗用検知は常に 401。ファミリ失効の DB 失敗は警告＋カウンタへ格下げし、
        // 検知シグナルが 500 に化けないようにする（冪等 UPDATE なので再送で再試行可）。
        if let Err(error) = revoke_refresh_family(&state, &family_id).await {
            state
                .metrics
                .token_cleanup_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("refresh reuse family revocation failed: {error}");
        }
        return Err(AppError::Unauthorized(
            "refresh token reuse detected; token family revoked".to_string(),
        ));
    }
    if refresh_token_expired(&expires_at, Utc::now()) {
        return Err(AppError::Unauthorized("refresh token expired".to_string()));
    }

    // ADR-0013 P4 item7: sub 失効チェックは write_lock 後の tx 内へ移動する。
    // 下の (d) のトランザクション内で CHECK + 未使用トークン消費を原子的に行い、
    // back-channel logout との競合で失効済みトークンが取り残されないようにする。

    // (a) BAN チェックは BEGIN より前に移動する。共通ゲートでの拒否を
    //     write_lock 保持中に行わない（判定順序は従来どおり fail-closed）。
    ensure_user_not_banned(&state.db, &sub).await?;

    // (b) セッション claims / JWT の事前計算も BEGIN より前に済ませる。
    //     署名や Mutex 取得を tx の外で完了させ、tx 内は DB 操作だけにする。
    let now_ts = Utc::now().timestamp() as usize;
    let expiration = (Utc::now() + Duration::seconds(SESSION_TTL_SECS)).timestamp() as usize;
    let iat = {
        let revoked_subs = state
            .revoked_subs_before
            .lock()
            .map_err(|_| AppError::Internal("session store is poisoned".to_string()))?;
        match revoked_subs.get(&sub).copied() {
            Some(threshold) => std::cmp::max(now_ts, threshold.saturating_add(1)),
            None => now_ts,
        }
    };
    let session_claims = Claims {
        sub: sub.clone(),
        exp: expiration,
        sid: Some(Uuid::new_v4().to_string()),
        iat: Some(iat),
    };
    let session_token = jsonwebtoken::encode(
        &state.jwt_keys.header(),
        &session_claims,
        state.jwt_keys.encoding_key(),
    )
    .map_err(|e| AppError::Internal(format!("JWT generation failed: {e}")))?;

    // (d) 消費 UPDATE と新トークン INSERT を単一 tx で原子的に実行する。
    //     write_lock → BEGIN → UPDATE → changes() 判定 → INSERT(in_tx) → COMMIT。
    //     write_lock が Mutex poison を検出しても panic せず、ここでの `?` により
    //     AppError::Internal として伝播する（begin_write_tx_sql 経由）。
    let (write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    // sub の失効閾値が DB に残っている間は refresh を許可しない。
    // 判定とトークン消費を同じ tx に閉じ込め、競合時の取りこぼしを防ぐ。
    let mut revoked_rows = tx
        .query("SELECT 1 FROM revoked_subs WHERE sub = ?", [sub.clone()])
        .await?;
    let sub_revoked = revoked_rows.next().await?.is_some();
    drop(revoked_rows);
    if sub_revoked {
        // 失効済み sub に紐づく未使用リフレッシュトークンを同一 tx で消費する。
        tx.execute(
            "UPDATE refresh_tokens SET used_at = datetime('now') WHERE sub = ? AND used_at IS NULL",
            [sub.clone()],
        )
        .await?;
        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("Transaction commit failed: {e}")))?;
        drop(write_guard);
        return Err(AppError::Unauthorized(
            "session for this subject has been revoked".to_string(),
        ));
    }
    let updated = tx
        .execute(
            "UPDATE refresh_tokens SET used_at = datetime('now') WHERE token_hash = ? AND used_at IS NULL",
            [token_hash],
        )
        .await?;
    if updated == 0 {
        // 競合して既に消費済み。tx をロールバックし、ガードを解放してから
        // 別tx でファミリ失効を行う（ガード保持のまま再取得するとデッドロック）。
        tx.rollback()
            .await
            .map_err(|e| AppError::Internal(format!("Transaction rollback failed: {e}")))?;
        drop(write_guard);
        if let Err(error) = revoke_refresh_family(&state, &family_id).await {
            state
                .metrics
                .token_cleanup_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("refresh reuse family revocation failed: {error}");
        }
        return Err(AppError::Unauthorized(
            "refresh token reuse detected; token family revoked".to_string(),
        ));
    }
    // 既存 tx のまま新トークンを INSERT する。
    // issue_refresh_token（別tx 取得）を呼ぶと write_lock 再取得でデッドロックする。
    let new_refresh = issue_refresh_token_in_tx(&tx, &sub, &family_id).await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    drop(write_guard);

    let secure = state
        .oidc
        .as_ref()
        .map(|oidc| oidc.config.cookie_secure)
        .unwrap_or(true);
    let mut response = Json(VerifyResponse {
        authorized: true,
        user_hash: Some(sub),
        token: Some(session_token),
    })
    .into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, refresh_cookie(&new_refresh, secure)?);
    Ok(response)
}

/// logout token の `sub` 側失効を処理する。
///
/// `sid` 側（`revoke_session`）と独立に呼び出すため、ここで返ったエラーは
/// caller が集約する。再送・古い `iat` は UPSERT の変更件数で冪等にスキップする。
async fn revoke_sub_from_logout_token(
    state: &Arc<AppState>,
    sub: &str,
    revoked_at: usize,
) -> Result<(), AppError> {
    // 更新時刻は受け取った logout token の iat とする。再送や古いトークンは
    // 閾値を前進させず、冪等に成功応答を返す（DB 側 UPSERT の変更件数で判定）。
    // プロセス再起動後も失効を維持するため DB 側の閾値を先にコミットする。
    // logout token の検証（HTTP / JWKS）はすべて上流で完了済みなので、
    // ロック取得中に外部呼び出しが発生して他書き込みを止めることはない。
    let (write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    let changed = tx
        .execute(
            "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)
             ON CONFLICT(sub) DO UPDATE SET revoked_at = excluded.revoked_at,
                 updated_at = CURRENT_TIMESTAMP
             WHERE revoked_subs.revoked_at < excluded.revoked_at",
            (sub.to_string(), revoked_at as i64),
        )
        .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    drop(write_guard);

    // ADR-0013 P4 item8: 変更 0 件（同一 iat の再送／古いトークン）でも
    // メモリ更新は不要だが、未使用リフレッシュトークンの消費は必ず実行する。
    // 以前はここで早期 return し、UPSERT だけコミット済みで消費前の部分失敗を
    // 再送した際にトークンが取り残されていた。UPDATE は冪等なので再送に安全。
    if changed > 0 {
        // ban_user / unban_user と同じく poison は警告へ格下げし、
        // ロック失敗に関係なく下流のトークン消費へ進む（DB 閾値が正本）。
        match state.revoked_subs_before.lock() {
            Ok(mut before) => {
                before.insert(sub.to_string(), revoked_at);
            }
            Err(_) => tracing::warn!(
                "revoked_subs_before cache is poisoned; DB threshold remains authoritative"
            ),
        }
    }
    // 失効前に発行された未使用リフレッシュトークンを消費し、refresh からの
    // 迂回（iat = 閾値+1 の JWT 発行）を防ぐ。DB 状態なので再起動後も有効。
    revoke_refresh_tokens_for_sub(state, sub).await?;
    Ok(())
}

/// OIDC Back-Channel Logout。`sid` と `sub` の失効を独立に試行し、
/// 片方が失敗してもう一方を必ず実行する。失敗は集約して返す。
pub async fn backchannel_logout(
    State(state): State<Arc<AppState>>,
    Form(payload): Form<LogoutTokenRequest>,
) -> Result<StatusCode, AppError> {
    let oidc = state
        .oidc
        .as_ref()
        .ok_or_else(|| AppError::NotImplemented("OIDC is not configured".to_string()))?;
    let claims = verify_logout_token(&state.http_client, oidc, &payload.logout_token).await?;
    // `claims.sid` / `claims.sub` を move しても読めるよう、Copy な iat を先に退避する。
    let revoked_at = claims.iat;

    let mut failures: Vec<String> = Vec::new();

    // sid 側の DB エラーで sub 側を止めないよう、結果をここで受け止めて次へ進む。
    if let Some(sid) = claims.sid
        && let Err(error) = crate::revoke_session(&state, &sid).await
    {
        failures.push(format!("sid revocation failed: {}", error));
    }

    if let Some(sub) = claims.sub
        && let Err(error) = revoke_sub_from_logout_token(&state, &sub, revoked_at).await
    {
        failures.push(format!("sub revocation failed: {}", error));
    }

    if !failures.is_empty() {
        return Err(AppError::Internal(format!(
            "back-channel logout partially failed: {}",
            failures.join("; ")
        )));
    }

    Ok(StatusCode::OK)
}
