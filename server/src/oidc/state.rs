use crate::AppError;
use jsonwebtoken::jwk::JwkSet;
#[cfg(test)]
use std::time::Duration as StdDuration;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

use super::{JWKS_TTL, MAX_PENDING_AUTH, OidcConfig, PENDING_TTL, validate_oidc_config_with};

pub(crate) struct PendingAuth {
    pub(super) nonce: String,
    pub(super) code_verifier: String,
    pub(super) created_at: Instant,
}

/// TTL を過ぎた pending を一括削除し、削除件数を返す。
/// `take_pending` と `register_pending` の双方から呼び、取出しが無い経路でも掃除されるようにする。
fn purge_expired_pending(pending: &mut HashMap<String, PendingAuth>) -> usize {
    let now = Instant::now();
    let before = pending.len();
    pending.retain(|_, auth| now.saturating_duration_since(auth.created_at) < PENDING_TTL);
    before - pending.len()
}

pub struct OidcState {
    pub(super) config: OidcConfig,
    pending: Mutex<HashMap<String, PendingAuth>>,
    jwks_cache: Mutex<Option<(JwkSet, Instant)>>,
}

impl OidcState {
    pub fn new(config: OidcConfig) -> Self {
        Self {
            config,
            pending: Mutex::new(HashMap::new()),
            jwks_cache: Mutex::new(None),
        }
    }

    /// カンマ区切りの設定値を空要素を除いて分割する。
    fn split_config_list(value: &str) -> Vec<String> {
        value
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// 必須の環境変数が揃っている場合だけ有効化する。
    /// 不完全な設定で中途半端に起動しないよう fail-closed にする。
    /// 不正な値が設定されていた場合は `from_env_with` が返す Err を伝播させ、
    /// 起動を拒否する（auth_time / max_age 検証の黙った無効化を防ぐ）。
    pub fn from_env() -> Option<Arc<Self>> {
        match Self::from_env_with(|name: &str| std::env::var(name)) {
            Ok(state) => state,
            Err(message) => panic!("invalid OIDC configuration: {message}"),
        }
    }

    /// 環境変数の読み取りを注入した `from_env` の本体。
    ///
    /// 本番は `from_env()` が `std::env::var` をそのまま渡す。テストは文字列マップを
    /// Result 契約で返すヘルパを渡すことでプロセス環境を汚さずに、必須変数の欠落と
    /// 各オプションの境界値を並列に検証できる。
    ///
    /// 必須変数の欠落は `Ok(None)`（OIDC 無効）だが、値が存在するのに不正な
    /// 場合は `Err` を返す。非 UTF-8 は「未設定」ではなく不正値として扱い、
    /// `enabled=true` のままハードエラーを優先して起動拒否する（防御的）。
    /// 特に `OIDC_MAX_AUTH_AGE_SECS` は 0 / 負 / 非数値 / オーバーフロー /
    /// 上限（30日）超過を捨てると max_age 検証が黙って無効化されるため、
    /// フォールバックせず起動拒否にする（fail-closed）。
    /// 判定は `validate_oidc_config_with` に集約し、ここでは秘密値の読み出しと
    /// `OidcState` の組み立てだけを行う（doctor へは渡さない）。
    pub(crate) fn from_env_with<F>(lookup: F) -> Result<Option<Arc<Self>>, String>
    where
        F: Fn(&str) -> Result<String, std::env::VarError>,
    {
        let validation = validate_oidc_config_with(&lookup);
        // 不正値（非 UTF-8 を含む）は enabled 判定より先に拒否する。
        // ハードエラーを「未設定」扱いの Ok(None) へ流さないための防御的順序。
        if let Some(error) = validation.hard_errors.first() {
            return Err((*error).to_string());
        }
        if !validation.enabled {
            return Ok(None);
        }

        let (
            issuer,
            client_id,
            client_secret,
            redirect_uri,
            authorization_endpoint,
            token_endpoint,
            jwks_uri,
        ) = match (
            lookup("OIDC_ISSUER").ok(),
            lookup("OIDC_CLIENT_ID").ok(),
            lookup("OIDC_CLIENT_SECRET").ok(),
            lookup("OIDC_REDIRECT_URI").ok(),
            lookup("OIDC_AUTHORIZATION_ENDPOINT").ok(),
            lookup("OIDC_TOKEN_ENDPOINT").ok(),
            lookup("OIDC_JWKS_URI").ok(),
        ) {
            (
                Some(issuer),
                Some(client_id),
                Some(client_secret),
                Some(redirect_uri),
                Some(authorization_endpoint),
                Some(token_endpoint),
                Some(jwks_uri),
            ) => (
                issuer,
                client_id,
                client_secret,
                redirect_uri,
                authorization_endpoint,
                token_endpoint,
                jwks_uri,
            ),
            // validation.enabled が真なら到達しない。fail-closed の保険として残す。
            _ => return Ok(None),
        };
        let scopes = lookup("OIDC_SCOPES")
            .ok()
            .unwrap_or_else(|| "openid".to_string());
        let required_acr = lookup("OIDC_REQUIRED_ACR")
            .ok()
            .map(|value| Self::split_config_list(&value))
            .unwrap_or_default();
        let required_amr = lookup("OIDC_REQUIRED_AMR")
            .ok()
            .map(|value| Self::split_config_list(&value))
            .unwrap_or_default();

        Ok(Some(Arc::new(Self::new(OidcConfig {
            issuer,
            client_id,
            client_secret,
            redirect_uri,
            authorization_endpoint,
            token_endpoint,
            jwks_uri,
            scopes,
            cookie_secure: validation.cookie_secure,
            clock_skew_secs: validation.clock_skew_secs,
            required_acr: std::sync::Arc::new(std::sync::Mutex::new(required_acr)),
            required_amr: std::sync::Arc::new(std::sync::Mutex::new(required_amr)),
            max_auth_age_secs: std::sync::Arc::new(std::sync::Mutex::new(
                validation.max_auth_age_secs,
            )),
        }))))
    }

    /// テスト用: 要求する保証レベルを設定する（本番は環境変数から読む）。
    #[cfg(test)]
    pub fn set_required_assurance(&self, acr: Vec<String>, amr: Vec<String>) {
        *self.config.required_acr.lock().unwrap() = acr;
        *self.config.required_amr.lock().unwrap() = amr;
    }

    /// テスト用: 認証からの最大経過時間を設定する（本番は環境変数から読む）。
    #[cfg(test)]
    pub fn set_max_auth_age(&self, seconds: Option<u64>) {
        *self.config.max_auth_age_secs.lock().unwrap() = seconds;
    }

    /// テスト用: `from_env_with` が解析した設定を読み取る（本番コードからは使わない）。
    #[cfg(test)]
    pub(crate) fn config(&self) -> &OidcConfig {
        &self.config
    }

    /// Cookie 発行・削除で共有する `cookie_secure` の単一ソース。
    pub(crate) fn cookie_secure(&self) -> bool {
        self.config.cookie_secure
    }

    /// OIDC client_id。verified_claims の audience フォールバック等で使用する。
    pub(crate) fn client_id(&self) -> &str {
        &self.config.client_id
    }

    /// 期限切れ pending を回収し、削除件数を返す。
    /// `register_pending` / `take_pending` は認証リクエストが来たときだけ掃除するため、
    /// 起動時 purge や周期 tick からも呼んでアイドル中の古いエントリを回収する。
    /// ロック取得に失敗した場合は best-effort として 0 を返す。
    pub(crate) fn sweep_expired_pending(&self) -> usize {
        self.pending
            .lock()
            .map(|mut pending| purge_expired_pending(&mut pending))
            .unwrap_or(0)
    }

    /// 期限切れを掃除したうえで pending を登録する。
    /// 上限に達している場合は 429（TooManyRequests）を返し、新規エントリを増やさない。
    /// 認証開始は未認証で呼べるため、ここがメモリ枯渇に対する境界になる（R1-23）。
    pub(crate) fn register_pending(
        &self,
        auth_state: String,
        pending: PendingAuth,
    ) -> Result<(), AppError> {
        let mut store = self
            .pending
            .lock()
            .map_err(|_| AppError::Internal("OIDC pending store is poisoned".to_string()))?;
        purge_expired_pending(&mut store);
        if store.len() >= MAX_PENDING_AUTH {
            return Err(AppError::TooManyRequests(
                "too many pending OIDC authorizations".to_string(),
            ));
        }
        store.insert(auth_state, pending);
        Ok(())
    }

    pub(super) fn take_pending(&self, state: &str) -> Result<PendingAuth, AppError> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| AppError::Internal("OIDC pending store is poisoned".to_string()))?;
        purge_expired_pending(&mut pending);
        pending
            .remove(state)
            .ok_or_else(|| AppError::BadRequest("invalid or expired state".to_string()))
    }

    pub(super) fn cached_jwks(&self) -> Option<JwkSet> {
        let cache = self.jwks_cache.lock().ok()?;
        cache.as_ref().and_then(|(jwks, fetched_at)| {
            if fetched_at.elapsed() < JWKS_TTL {
                Some(jwks.clone())
            } else {
                None
            }
        })
    }

    pub(super) fn store_jwks(&self, jwks: JwkSet) {
        if let Ok(mut cache) = self.jwks_cache.lock() {
            *cache = Some((jwks, Instant::now()));
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_nonce(&self, state: &str) -> Option<String> {
        self.pending
            .lock()
            .ok()?
            .get(state)
            .map(|auth| auth.nonce.clone())
    }

    /// テスト用: `register_pending` に渡すダミーの pending を生成する。
    #[cfg(test)]
    pub(crate) fn test_pending(nonce: &str) -> PendingAuth {
        PendingAuth {
            nonce: nonce.to_string(),
            code_verifier: "test-code-verifier".to_string(),
            created_at: Instant::now(),
        }
    }

    /// テスト用: 現在保持している pending の数。
    #[cfg(test)]
    pub(crate) fn pending_count(&self) -> usize {
        self.pending.lock().map(|store| store.len()).unwrap_or(0)
    }

    /// テスト用: 指定 state の `created_at` を TTL 超過分だけ過去にずらす。
    /// 期限切れエントリが `register_pending` で回収されることを検証する。
    #[cfg(test)]
    pub(crate) fn expire_pending(&self, state: &str) {
        if let Ok(mut store) = self.pending.lock()
            && let Some(auth) = store.get_mut(state)
        {
            auth.created_at -= PENDING_TTL + StdDuration::from_secs(1);
        }
    }
}
