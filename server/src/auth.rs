use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use common::Claims;
use jsonwebtoken::encode;
use libsql::Connection;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::warn;
use uuid::Uuid;

use crate::*;

/// 開発用モック認証の nonce を発行から5分間、単回消費で保持する。
/// 本番は OIDC 経路 (`state`/`nonce`) を使うため、ここは開発専用。
pub(crate) static MOCK_NONCES: std::sync::LazyLock<Mutex<HashMap<String, std::time::Instant>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
pub(crate) const MOCK_NONCE_TTL: Duration = Duration::from_secs(300);

/// テスト用: モック nonce を直接発行してストアへ登録する。
#[cfg(test)]
pub fn issue_mock_nonce_for_test() -> String {
    let nonce = Uuid::new_v4().to_string();
    let mut nonces = MOCK_NONCES.lock().expect("nonce store");
    nonces.insert(nonce.clone(), std::time::Instant::now());
    nonce
}

pub async fn auth_login(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Oid4vpRequest>, AppError> {
    // 開発用モック経路を本番相当で公開しない（設計書との整合）。
    if !state.allow_mock_auth {
        return Err(AppError::NotImplemented(
            "mock authentication is disabled".to_string(),
        ));
    }
    let nonce = Uuid::new_v4().to_string();
    {
        let mut nonces = MOCK_NONCES
            .lock()
            .map_err(|_| AppError::Internal("nonce store is poisoned".to_string()))?;
        let now = std::time::Instant::now();
        nonces.retain(|_, issued| now.duration_since(*issued) <= MOCK_NONCE_TTL);
        nonces.insert(nonce.clone(), now);
    }
    let presentation_definition_uri =
        "https://guild.example.com/api/presentation-definition".to_string();

    Ok(Json(Oid4vpRequest {
        nonce,
        presentation_definition_uri,
    }))
}

/// 信頼属性経路の `user_hash` を `issuer` + `signed_subject` から導出する（R2-USERHASH）。
///
/// `nonce` / `birthdate` / `country` は導出入力に含めない。adapter の一段目で
/// `signed_subject` の空を拒否しているが、導出側でも二段目として明示的に
/// 403（TrustedAttributeRequired）とし、空文字列から主体 ID が発行されないようにする。
pub(crate) fn verified_age_user_hash(
    verified: &verified_age::VerifiedAge,
) -> Result<String, AppError> {
    if verified.signed_subject.trim().is_empty() {
        return Err(age_validation_error_to_app_error(
            common::age::AgeValidationError::TrustedAttributeRequired,
        ));
    }
    Ok(sha256_hex(format!(
        "verified-age:v1:{}:{}",
        verified.issuer, verified.signed_subject
    )))
}

/// セッション発行が完了した後にだけ、不要になった旧失効閾値を DB・メモリから削除する。
///
/// 発行（JWT 署名 / refresh token 登録）より前に旧閾値を消すと、その後の発行失敗で
/// 旧 JWT（`iat <= 旧閾値`）が復活するため、`auth_verify` と OIDC callback は
/// この関数を発行の完了後に呼ぶ。DB コミットを先に行い、成功後にメモリを更新する。
/// 並行して back-channel logout が新しい閾値を登録した場合は削除しない。
/// ADR-0013 P4: 旧失効閾値の削除失敗を 500 から警告＋メトリクスへ格下げする。
/// 旧閾値は `clear_superseded_revocation` 側で残るため、セッション発行はそのまま完了する。
pub(crate) fn note_revocation_clear_failure(state: &Arc<AppState>, error: &AppError) {
    warn!(
        "failed to clear superseded revocation threshold; keeping the old threshold: {}",
        error
    );
    state
        .metrics
        .revocation_clear_failures
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) async fn clear_superseded_revocation(
    state: &Arc<AppState>,
    sub: &str,
    old_threshold: Option<usize>,
) -> Result<(), AppError> {
    let Some(old_threshold) = old_threshold else {
        return Ok(());
    };
    if let Err(err) = oidc::delete_superseded_revocation(&state.db, sub, old_threshold as i64).await
    {
        // DB が失敗したらメモリを旧閾値へ戻す（先に remove していないため通常は
        // 不要だが、並行更新で消えていた場合に復元する）。新しい閾値は上書きしない。
        state
            .revoked_subs_before
            .lock()
            .map_err(|_| AppError::Internal("session store is poisoned".to_string()))?
            .entry(sub.to_string())
            .or_insert(old_threshold);
        return Err(err);
    }
    let mut revoked_subs = state
        .revoked_subs_before
        .lock()
        .map_err(|_| AppError::Internal("session store is poisoned".to_string()))?;
    if revoked_subs
        .get(sub)
        .is_some_and(|current| *current <= old_threshold)
    {
        revoked_subs.remove(sub);
    }
    Ok(())
}

pub async fn auth_verify(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<VerifyRequest>,
) -> Result<Json<VerifyResponse>, AppError> {
    // セッション発行の全経路を同じ設定ゲートに載せる。verified_claims 検証と
    // nonce 消費より前に fail-closed 判定を行い、設定未充足を 403 で拒否する。
    // require_explicit_configuration が有効なのに必須設定値が未充足なら、
    // 信頼属性経路（verified_claims）であっても設定ゲートを通過させない。
    // TrustedAttributeRequired 自体は verified_claims で充足されるため、
    // ensure_age_policy_configured（probe 経路）はここでは使わない。
    if state.age_policy.require_explicit_configuration
        && !state.age_policy.configuration_satisfied()
    {
        return Err(age_validation_error_to_app_error(
            common::age::AgeValidationError::ConfigurationRequired,
        ));
    }
    // trusted_mode（署名済み属性必須）では verified_claims 提示時に自己申告の
    // birth_date / country_code を必須としない（署名済みクレームのみで判定する）。
    // 既定モードでは自己申告が年齢判定の入力のため欠落を許容せず、
    // 既存契約どおり nonce 検証より前に必須チェックを行う。
    let self_reported = payload.verified_claims.is_none();
    let birth_date = match payload.birth_date.as_deref() {
        Some(value) => Some(value),
        None if self_reported => {
            return Err(AppError::BadRequest("birth_date is required".to_string()));
        }
        None => None,
    };
    let country_code = match payload.country_code.as_deref() {
        Some(value) => Some(value),
        None if self_reported => {
            return Err(AppError::BadRequest("country_code is required".to_string()));
        }
        None => None,
    };
    // DEC-01: verified_claims は allow_mock_auth 有効時のみ受理する。
    // 自己申告の birth_date / country_code は「検証済み属性」へ昇格させない。
    let is_mock = payload.presentation_token == "mock_token" && state.allow_mock_auth;
    let trusted_mode = state.age_policy.enforcement_mode
        == common::age::AgeEnforcementMode::TrustedAttributeRequired;
    let verified_age = if let Some(ref claims) = payload.verified_claims {
        if !is_mock {
            // 本番（mock 無効）では署名付き属性の入力経路が未接続のため受理しない。
            return Err(age_validation_error_to_app_error(
                common::age::AgeValidationError::TrustedAttributeRequired,
            ));
        }
        let nonce = payload.nonce.as_deref().ok_or_else(|| {
            age_validation_error_to_app_error(
                common::age::AgeValidationError::TrustedAttributeRequired,
            )
        })?;
        // 単回消費契約: verify の成否にかかわらず、ここで nonce を先に消費する。
        // 検証失敗後に同一 nonce で別の署名済み属性を再提示できないようにする。
        {
            let mut nonces = MOCK_NONCES
                .lock()
                .map_err(|_| AppError::Internal("nonce store is poisoned".to_string()))?;
            let now = std::time::Instant::now();
            nonces.retain(|_, issued| now.duration_since(*issued) <= MOCK_NONCE_TTL);
            match nonces.remove(nonce) {
                Some(_) => {}
                None => {
                    return Err(AppError::BadRequest("invalid or reused nonce".to_string()));
                }
            }
        }
        // audience は OIDC client_id をフォールバックに使用する。
        let audience = state
            .oidc
            .as_ref()
            .map(|oidc| oidc.client_id())
            .unwrap_or("");
        Some(
            verified_age::VerifiedAgeAdapter::from_policy(&state.age_policy).verify(
                &claims.attribute.issuer,
                claims,
                nonce,
                audience,
            )?,
        )
    } else if trusted_mode {
        // 欠落は TrustedAttributeRequired と同等の 403（自己申告では通過しない）。
        return Err(age_validation_error_to_app_error(
            common::age::AgeValidationError::TrustedAttributeRequired,
        ));
    } else {
        None
    };

    // nonce は verified_claims 分岐で verify より先に消費済み（単回消費契約）。
    // ここではモック presentation_token 経路（verified_claims 無し）の nonce を消費する。
    // 消費済み nonce は PoP 検証でも再利用するため、スコープ外でも参照できるよう保持する。
    let verified_key = if payload.presentation_token == "mock_token" && state.allow_mock_auth {
        if payload.verified_claims.is_none() {
            let nonce = payload
                .nonce
                .as_deref()
                .ok_or_else(|| AppError::BadRequest("nonce is required".to_string()))?;
            let mut nonces = MOCK_NONCES
                .lock()
                .map_err(|_| AppError::Internal("nonce store is poisoned".to_string()))?;
            let now = std::time::Instant::now();
            nonces.retain(|_, issued| now.duration_since(*issued) <= MOCK_NONCE_TTL);
            match nonces.remove(nonce) {
                Some(_) => {}
                None => {
                    return Err(AppError::BadRequest("invalid or reused nonce".to_string()));
                }
            }
        }
        if trusted_mode {
            // 検証済み birthdate / country で判定し、自己申告値は一切使わない。
            let verified = verified_age
                .as_ref()
                .expect("trusted mode requires verified claims");
            let tz = configured_tz();
            let today = today_for_policy(chrono::Utc::now(), tz.as_deref());
            let age = common::age::calculate_age(&verified.birthdate, today)
                .map_err(age_validation_error_to_app_error)?;
            let threshold = state.age_policy.minimum_age_for(&verified.country);
            if age < threshold {
                return Err(AppError::Forbidden(format!(
                    "Age verification failed for {}: age {}, required {}",
                    verified.country, age, threshold
                )));
            }
        } else {
            // 既定モードは自己申告ベースを維持（R1 item9: 自動昇格しない）。
            let birth_date = birth_date
                .ok_or_else(|| AppError::BadRequest("birth_date is required".to_string()))?;
            let country_code = country_code
                .ok_or_else(|| AppError::BadRequest("country_code is required".to_string()))?;
            validate_age(&state.age_policy, birth_date, country_code)?;
        }

        // PoP は opt-in。nonce の単回消費が完了した直後に検証し、検証失敗時も
        // nonce は消費済みのままとする（再提示は 400 で拒否される）。
        if let Some(pop) = &payload.proof_of_possession {
            use base64::Engine;
            // DoS 対策: デコード前の粗い上限とデコード後の厳密な上限を両方掛ける。
            // 公開鍵 DER は jpki.rs の MAX_CERT_DER_LEN (16 KiB) と同値。
            const MAX_POP_SIGNATURE_LEN: usize = 512;
            const MAX_POP_PUBLIC_KEY_DER_LEN: usize = 16 * 1024;
            if pop.signature.len() > MAX_POP_SIGNATURE_LEN * 2 {
                return Err(AppError::Unauthorized(
                    "PoP signature is too large".to_string(),
                ));
            }
            let signature = base64::engine::general_purpose::STANDARD
                .decode(pop.signature.as_bytes())
                .map_err(|_| {
                    AppError::Unauthorized("Invalid PoP signature encoding".to_string())
                })?;
            if signature.len() > MAX_POP_SIGNATURE_LEN {
                return Err(AppError::Unauthorized(
                    "PoP signature is too large".to_string(),
                ));
            }
            let der = payload
                .public_key_der
                .as_deref()
                .ok_or_else(|| AppError::Unauthorized("PoP requires public_key_der".to_string()))?;
            if der.len() > MAX_POP_PUBLIC_KEY_DER_LEN {
                return Err(AppError::Unauthorized(
                    "PoP public key DER is too large".to_string(),
                ));
            }
            // 検証対象はサーバーが発行し今消費した nonce。pop.nonce は
            // envelope の記録値であり、発行契約との一致だけを確認する。
            if pop.nonce != payload.nonce.as_deref().unwrap_or("") {
                return Err(AppError::Unauthorized(
                    "PoP nonce does not match the issued nonce".to_string(),
                ));
            }
            // 公開鍵はリクエストの SPKI DER をそのまま流用し、証明書パースは通さない。
            jpki::verify_proof_of_possession(
                der,
                payload.nonce.as_deref().unwrap_or(""),
                &signature,
            )?;
        }
        payload.public_key_der.clone()
    } else {
        let der = jpki::verify_presentation(
            &payload.presentation_token,
            payload.public_key_der.clone(),
            state.allow_mock_auth,
            state.jpki_trust_anchor.as_deref(),
        )?;
        // 実証明書経路は所有証明（PoP）なしではセッションを発行しない。
        // 公開証明書の提示だけでは秘密鍵の保持を証明できず、他人名義の
        // セッション取得が可能になるため、fail-closed で拒否する。
        let Some(pop) = &payload.proof_of_possession else {
            return Err(AppError::Forbidden(
                "proof of possession is required for certificate presentation".to_string(),
            ));
        };
        // 年齢検証も mock 経路と同一ゲートを通す。
        let birth_date =
            birth_date.ok_or_else(|| AppError::BadRequest("birth_date is required".to_string()))?;
        let country_code = country_code
            .ok_or_else(|| AppError::BadRequest("country_code is required".to_string()))?;
        validate_age(&state.age_policy, birth_date, country_code)?;
        {
            use base64::Engine;
            const MAX_POP_SIGNATURE_LEN: usize = 512;
            if pop.signature.len() > MAX_POP_SIGNATURE_LEN * 2 {
                return Err(AppError::Unauthorized(
                    "PoP signature is too large".to_string(),
                ));
            }
            let signature = base64::engine::general_purpose::STANDARD
                .decode(pop.signature.as_bytes())
                .map_err(|_| {
                    AppError::Unauthorized("Invalid PoP signature encoding".to_string())
                })?;
            if signature.len() > MAX_POP_SIGNATURE_LEN {
                return Err(AppError::Unauthorized(
                    "PoP signature is too large".to_string(),
                ));
            }
            if pop.nonce != payload.nonce.as_deref().unwrap_or("") {
                return Err(AppError::Unauthorized(
                    "PoP nonce does not match the issued nonce".to_string(),
                ));
            }
            jpki::verify_proof_of_possession(
                &der,
                payload.nonce.as_deref().unwrap_or(""),
                &signature,
            )?;
        }
        Some(der)
    };

    let user_hash = if let Some(ref verified) = verified_age {
        // 信頼属性経路は issuer + signed_subject 由来（R2-USERHASH）。
        // public_key_der が併送されても主体識別子を切り替えない。
        verified_age_user_hash(verified)?
    } else if let Some(ref der) = verified_key {
        sha256_hex(&der[..])
    } else {
        let birth_date =
            birth_date.ok_or_else(|| AppError::BadRequest("birth_date is required".to_string()))?;
        let country_code = country_code
            .ok_or_else(|| AppError::BadRequest("country_code is required".to_string()))?;
        sha256_hex(format!("{}:{}", birth_date, country_code).as_bytes())
    };

    // 事前ゲート（年齢ゲートの呼び出し順は変更しない）。ただしこの時点と
    // write tx 取得の間で BAN が入り込む窓があるため、tx 内でもう一度検査する。
    ensure_user_not_banned(&state.db, &user_hash).await?;

    // 共有 Connection への INSERT は write_lock 配下の tx で行う。
    // ロック外の autocommit 書き込みは他トランザクションの BEGIN に取り込まれ、
    // その ROLLBACK でユーザー登録だけ失われる可能性がある。
    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    // BAN 原子化: 事前チェックから iat 採番号までの間に BAN がコミットされても
    // セッションを発行しないよう、write_lock を保持した tx 内で users.is_banned を
    // 再読し、有効な BAN なら 403 で拒否する（tx は drop でロールバックされる）。
    // 判定述語は ensure_user_not_banned と同じ（期限切れ BAN は通過、NULL は継続）。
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
        drop(tx);
        drop(_write_guard);
        return Err(AppError::Forbidden("User is banned".to_string()));
    }
    drop(ban_rows);
    if let Some(der) = verified_key {
        tx.execute(
            "INSERT INTO users (user_hash, public_key_der) VALUES (?, ?) ON CONFLICT(user_hash) DO UPDATE SET public_key_der = excluded.public_key_der",
            (user_hash.clone(), der)
        ).await?;
    } else {
        tx.execute(
            "INSERT OR IGNORE INTO users (user_hash) VALUES (?)",
            [user_hash.clone()],
        )
        .await?;
    }
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    // 下流の delete_superseded_revocation が同じ write_lock を取得するため、
    // ここで明示的に解放しないと自己デッドロックする。
    drop(_write_guard);

    let now = chrono::Utc::now();
    let now_ts = now.timestamp() as usize;
    let expiration = now
        .checked_add_signed(chrono::Duration::hours(24))
        .expect("valid timestamp")
        .timestamp() as usize;

    // 新しい認証セッションの発行により、過去セッション失効の閾値は不要になる。
    // ただしここでは閾値を読むだけに留め、削除は JWT 発行の完了後へ回す。
    // 発行前に削除すると署名失敗時に旧 JWT（iat <= 旧閾値）が復活するため。
    let (iat, old_threshold) = issued_iat_from_db(&state.db, &user_hash, now_ts).await?;

    let claims = Claims {
        sub: user_hash.clone(),
        exp: expiration,
        // JPKI 発行セッションにも sid を付与し、/auth/logout が
        // revoke_session を呼べるようにする（refresh は発行しないため
        // Cookie ファミリ失効は不要）。
        sid: Some(Uuid::new_v4().to_string()),
        iat: Some(iat),
    };

    let token = encode(
        &state.jwt_keys.header(),
        &claims,
        state.jwt_keys.encoding_key(),
    )
    .map_err(|e| AppError::Internal(format!("JWT generation failed: {}", e)))?;

    // JWT 発行が成功してから旧閾値を削除する（発行失敗時は失効を維持）。
    // ADR-0013 P4: 削除失敗は警告＋メトリクスへ格下げし、発行済みセッションを返す。
    if let Err(error) = clear_superseded_revocation(&state, &user_hash, old_threshold).await {
        note_revocation_clear_failure(&state, &error);
    }

    Ok(Json(VerifyResponse {
        authorized: true,
        user_hash: Some(user_hash),
        token: Some(token),
    }))
}

/// セッション ID を失効させ、DB と in-memory の両方へ記録する。
pub(crate) async fn revoke_session(state: &Arc<AppState>, sid: &str) -> Result<(), AppError> {
    // 書き込みは write_lock 配下の tx に閉じ込める。ロックを取らずに
    // autocommit で INSERT すると、並行する他 tx の BEGIN に取り込まれる。
    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    tx.execute(
        "INSERT OR IGNORE INTO revoked_sessions (sid) VALUES (?)",
        [sid.to_string()],
    )
    .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    // DB コミットが正本。positive-only キャッシュの poison は警告へ格下げし、
    // 失効記録の成功を返す（miss 時に DB を照会するため失効判定は維持）。
    match state.revoked_sessions.lock() {
        Ok(mut sessions) => {
            sessions.insert(sid.to_string());
        }
        Err(_) => tracing::warn!(
            "revoked_sessions cache is poisoned; DB revocation remains authoritative"
        ),
    }
    Ok(())
}

/// sid が失効済みかを確認する（AuthClaims 抽出器と logout の冪等判定で共用）。
/// メモリは positive-only キャッシュとして失効済み sid のみを保持し、
/// miss 時は必ず DB を照会する。否定結果はキャッシュしないため、
/// 他インスタンスで記録された失効も取りこぼさない。
pub(crate) async fn is_session_revoked(state: &Arc<AppState>, sid: &str) -> Result<bool, AppError> {
    // キャッシュ poison は警告へ格下げし、DB 正本の照会へ進む（miss 扱い）。
    let cached = match state.revoked_sessions.lock() {
        Ok(sessions) => sessions.contains(sid),
        Err(_) => {
            tracing::warn!("revoked_sessions cache is poisoned; falling back to DB");
            false
        }
    };
    if cached {
        return Ok(true);
    }
    let mut rows = state
        .db
        .query(
            "SELECT 1 FROM revoked_sessions WHERE sid = ? LIMIT 1",
            [sid.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// sub の失効閾値を DB の `revoked_subs.revoked_at` から照会し、
/// `iat <= revoked_at` なら失効と判定する。
/// メモリの `revoked_subs_before` は読まず DB を正本とすることで、
/// 他インスタンスの BAN / backchannel logout を即時に反映する。
/// DB エラーは fail-closed として `AppError::Internal` を返し、
/// 失効なし（`Ok(false)`）とみなさない。
pub(crate) async fn is_sub_revoked(
    db: &Connection,
    sub: &str,
    iat: Option<usize>,
) -> Result<bool, AppError> {
    // 捕捉しないクロージャは Copy なので3箇所で再利用できる。
    let db_err =
        |e: libsql::Error| AppError::Internal(format!("revoked_subs lookup failed: {}", e));
    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = ? LIMIT 1",
            [sub.to_string()],
        )
        .await
        .map_err(db_err)?;
    let Some(row) = rows.next().await.map_err(db_err)? else {
        return Ok(false);
    };
    let revoked_at: i64 = row.get(0).map_err(db_err)?;
    Ok((iat.unwrap_or(0) as i64) <= revoked_at)
}

/// セッションを失効させる。以後、同じ `sid` の JWT は拒否される。
/// 二重呼び出しは冪等: 既に失効済みの sid でも 200 を返す。
pub async fn logout(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    // AuthClaims 抽出器は失効済み sid を 401 で弾くため、logout では署名・期限を
    // 直接検証し、sid の失効判定は下の冪等分岐で行う。検証ロジックは抽出器と同じ
    // jwt_keys.decode を使うため、改ざん・期限切れトークンは従来どおり拒否される。
    // sub の失効閾値は抽出器と同じ is_sub_revoked を呼び、先に 401 を返す。
    let claims = {
        let auth_header = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| AppError::Unauthorized("Missing Authorization header".to_string()))?;
        if !auth_header.starts_with("Bearer ") {
            return Err(AppError::Unauthorized(
                "Invalid Authorization format".to_string(),
            ));
        }
        state
            .jwt_keys
            .decode::<Claims>(&auth_header[7..])
            .map_err(|e| AppError::Unauthorized(format!("Invalid token: {}", e)))?
            .claims
    };
    // ADR-0013 P4: 削除 Cookie を全分岐より先に組み立て、いずれの 401 / 失敗経路でも
    // ブラウザ側の refresh_token を必ず消去する。
    // Secure 属性は発行側 refresh_cookie と同じ OIDC 設定を単一ソースとして共有する。
    // OIDC 未構成（mock 認証等）では Secure を付与する（fail-closed）。
    let secure = state
        .oidc
        .as_ref()
        .map(|oidc| oidc.cookie_secure())
        .unwrap_or(true);
    let cookie = oidc::delete_refresh_cookie(secure)?;

    // R2-SERVER: 署名・期限だけでなく AuthClaims 抽出器と同じ sub 閾値を検査する。
    // BAN / back-channel logout 済みの sub は 401 とするが、Cookie は消去する。
    // 失効判定の DB 失敗でも 500 にせず、Cookie 消去を完遂させる（下流の sid 側が正本）。
    let sub_revoked = match is_sub_revoked(&state.db, &claims.sub, claims.iat).await {
        Ok(revoked) => revoked,
        Err(error) => {
            state
                .metrics
                .token_cleanup_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("logout subject revocation check failed: {error}");
            false
        }
    };
    if sub_revoked {
        let mut response = AppError::Unauthorized("Session revoked".to_string()).into_response();
        response
            .headers_mut()
            .append(header::SET_COOKIE, cookie.clone());
        return Ok(response);
    }
    if let Some(sid) = &claims.sid {
        // sid 側の確認・再記録失敗も警告＋カウンタへ格下げし、削除 Cookie を必ず返す。
        // DB 障害で失効記録が失敗しても、ブラウザ側トークンを残さないことを優先する。
        match is_session_revoked(&state, sid).await {
            Ok(true) => {}
            Ok(false) => {
                if let Err(error) = revoke_session(&state, sid).await {
                    state
                        .metrics
                        .token_cleanup_failures
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    tracing::warn!("logout session revocation failed: {error}");
                }
            }
            Err(error) => {
                state
                    .metrics
                    .token_cleanup_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tracing::warn!("logout session revocation check failed: {error}");
            }
        }
    }

    // リフレッシュトークンが添付されていれば、そのファミリを失効させる。
    // state Cookie と同じ基準で重複を拒否する（先勝ちで攻撃者の値を選ばない）。
    if let Some(token) = oidc::refresh_cookie_from_headers(&headers) {
        let token_hash = sha256_hex(token.as_bytes());
        // 読み取りカーソルを先に閉じてから BEGIN する。
        // R2-AUTH: family_id だけでなく sub も読み、JWT の claims.sub と束縛する。
        // 別 sub の Cookie を差し込まれてもファミリを失効させない（fail-closed）。
        // sid 失効は確定済み。SELECT 失敗でも 500 にせず、削除 Cookie を必ず返す。
        let token_row = match async {
            let mut rows = state
                .db
                .query(
                    "SELECT family_id, sub FROM refresh_tokens WHERE token_hash = ?",
                    [token_hash],
                )
                .await?;
            rows.next()
                .await?
                .map(|row| -> Result<(String, String), AppError> { Ok((row.get(0)?, row.get(1)?)) })
                .transpose()
        }
        .await
        {
            Ok(row) => row,
            Err(error) => {
                state
                    .metrics
                    .token_cleanup_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tracing::warn!("logout refresh token lookup failed: {error}");
                None
            }
        };
        match token_row {
            Some((family_id, token_sub)) if token_sub == claims.sub => {
                // sid の失効は既に確定済み。ファミリ失効が失敗しても Cookie は必ず削除し、
                // 警告＋カウンタへ格下げて 200 を返す（部分失敗で再ログイン可能にする）。
                // UPDATE ... WHERE used_at IS NULL なので再試行は冪等。
                match oidc::revoke_refresh_family(&state, &family_id).await {
                    Ok(()) => {}
                    Err(error) => {
                        state
                            .metrics
                            .token_cleanup_failures
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        tracing::warn!("logout refresh family cleanup failed: {error}");
                    }
                }
            }
            Some(_) => {
                // Cookie の sub が JWT と不一致。ファミリ更新を行わず 401 とする。
                // ADR-0013 P4: 不正な Cookie でもブラウザ側を即時消去するため、
                // 401 レスポンスへも refresh_token 削除 Cookie を付与してから返す。
                // 値はエコーしない固定文言（sid 失効は既に冪等に済んでいる）。
                let mut response = AppError::Unauthorized(
                    "refresh token subject does not match the session".to_string(),
                )
                .into_response();
                response
                    .headers_mut()
                    .append(header::SET_COOKIE, cookie.clone());
                return Ok(response);
            }
            None => {
                // 未知のトークンは従来どおりファミリ更新なしで継続し、Cookie を削除する。
            }
        }
    }
    // DB 側のファミリ失効だけではブラウザの Cookie が 30 日残るため、
    // 同じ Path/SameSite 属性の空 Cookie で即時削除する（cookie は分岐前に組み立て済み）。
    let mut response = Json(true).into_response();
    response.headers_mut().append(header::SET_COOKIE, cookie);
    Ok(response)
}

/// 開発用モック署名として受理する RSA-2048 署名のバイト長。
/// 空配列や不正長の全ゼロ列が `iter().all(|&b| b == 0)` で真になるため、
/// 長さも明示的に検証する（`ALLOW_MOCK_AUTH=1` のときのみ受理）。
pub(crate) const MOCK_SIGNATURE_LEN: usize = 256;

/// 256 バイトの全ゼロ署名だけを開発用モックとして扱う。
pub(crate) fn is_mock_signature(signature: &[u8]) -> bool {
    signature.len() == MOCK_SIGNATURE_LEN && signature.iter().all(|&b| b == 0)
}

pub async fn verify_user_signature(
    state: &AppState,
    user_hash: &str,
    data: &[u8],
    signature: &[u8],
) -> Result<bool, AppError> {
    let mut rows = state
        .db
        .query(
            "SELECT public_key_der FROM users WHERE user_hash = ?",
            [user_hash],
        )
        .await?;
    // mock 経路で作成されたユーザーは public_key_der が NULL であり得る。
    // NULL を Vec<u8> として読むと 500 になるため Option で受け、鍵が無い場合は
    // 検証不能として false を返して呼び出し側の 401 経路へ載せる。OIDC の
    // 「署名鍵未登録」プレースホルダは現行どおり 401 のまま（403/501 化は
    // 設計判断待ちのため変更しない）。
    let der: Option<Vec<u8>> = if let Some(row) = rows.next().await? {
        row.get::<Option<Vec<u8>>>(0)?
    } else {
        return Ok(false);
    };
    let Some(der) = der else {
        return Ok(false);
    };

    match common::verify_rsa_signature(&der, data, signature) {
        Ok(()) => Ok(true),
        Err(e) => {
            // Keep the crypto detail in logs; the client sees a generic 401.
            warn!("Signature verification failed: {}", e);
            Err(AppError::Unauthorized(
                "Invalid digital signature".to_string(),
            ))
        }
    }
}

pub async fn ensure_user_not_banned(db: &Connection, user_hash: &str) -> Result<(), AppError> {
    // 期限付き BAN は ban_until が現在時刻を過ぎた時点で通過させる。
    // NULL は無期限なので従来どおり BAN 継続。時刻比較は SQLite の
    // datetime('now') に任せ、RFC3339 と SQL datetime の書式差に依存しない。
    let mut rows = db
        .query(
            "SELECT is_banned, ban_until FROM users
             WHERE user_hash = ?
               AND is_banned = TRUE
               AND (ban_until IS NULL OR ban_until > datetime('now'))",
            [user_hash],
        )
        .await?;
    if rows.next().await?.is_some() {
        return Err(AppError::Forbidden("User is banned".to_string()));
    }
    Ok(())
}
