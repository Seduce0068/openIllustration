use crate::{
    AppError, AppState, ContentFilter, ContentMeta, ContentQuery, DEFAULT_CONTENT_LIMIT,
    FavoriteResponse, MAX_CONTENT_DESCRIPTION_BYTES, MAX_CONTENT_LIMIT, MAX_CONTENT_TAG_BYTES,
    MAX_CONTENT_TAGS, MAX_CONTENT_TITLE_BYTES, ModAuditCountRow, ModConclusionCountRow,
    ModGovernanceCountRow, ModStatsMonthly, ModStatsResponse, ModStatsTotals,
    PublicModStatsMonthly, PublicModStatsResponse, PublicModStatsTotals, VerifyRequest,
    VerifyResponse, allowed_origins, build_content_query, build_mod_stats, build_public_mod_stats,
    build_router, ensure_user_not_banned, escape_like, parse_content_query, parse_pagination,
    parse_tags_field,
    payments::{MAX_ORDER_JPY, PaymentOrder, PaymentVerification, PaymentVerifier},
    process_report_conclusion, sha256_hex, today_for_policy, update_content_status, validate_age,
    validate_age_at, validate_content_metadata, validate_jwt_secret, validate_upload_content,
    validate_upload_content_type,
};
use async_trait::async_trait;
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Form, Path, State},
    http::{HeaderValue, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use common::Claims;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use k256::ecdsa::SigningKey;
use libsql::Builder;
use p256::pkcs8::EncodePrivateKey;
use rsa::sha2::Sha256;
use rsa::{PrivateKey, pkcs8::EncodePublicKey};
use serde::Deserialize;
use serde_json::json;
use sha2::Digest as _;
use sha2::Sha256 as Sha2Sha256;
use sha3::{Digest, Keccak256};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tower::ServiceExt;

mod age_policy;
mod auth_logout;
mod auth_refresh;
mod auth_verify;
mod config_startup;
mod content_gateway;
mod content_listing_and_favorites;
mod content_upload;
mod fixtures;
mod jwt_keys;
mod me_export;
mod metrics_events;
mod migrations_db;
mod mod_stats;
mod moderation_appeals;
mod moderation_ban;
mod moderation_votes;
mod oidc_config;
mod oidc_flow;
mod oidc_tokens_and_pending;
mod payments_expiry;
mod payments_hd;
mod payments_lifecycle;
mod rate_limit;
mod reports_and_audit;
mod runtime_locks_and_purge;
mod security_network;
mod write_locks_and_proptest;

use fixtures::*;

/// テスト専用の決定的RNG。RSA 鍵生成のテストにだけ使う。
struct TestRng(u64);

impl TestRng {
    fn new() -> Self {
        // 同一プロセス内で連続して生成しても別の鍵になるようカウンタを混ぜる。
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self(0x9E37_79B9_7F4A_7C15 ^ n.wrapping_mul(0x2545_F491_4F6C_DD1D))
    }

    fn next_u64_inner(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

impl rsa::rand_core::TryRng for TestRng {
    type Error = rsa::rand_core::Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Ok((self.next_u64_inner() >> 32) as u32)
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Ok(self.next_u64_inner())
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        for chunk in dst.chunks_mut(8) {
            let value = self.next_u64_inner().to_le_bytes();
            chunk.copy_from_slice(&value[..chunk.len()]);
        }
        Ok(())
    }
}

impl rsa::rand_core::TryCryptoRng for TestRng {}

fn test_ipv6_peer() -> IpAddr {
    IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1))
}

/// プロセス環境変数を扱うテストの直列化に使う。
/// 書き手（`test_set_env` / `test_remove_env`）の呼び出し側は必ずこのロックを保持し、
/// 読み手は `lock_env_and_read` を通して値を取得する。
static ENV_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// `ENV_LOCK` を取得して環境変数を読み、取得したガードを返す。
/// 読み手も書き手と同じロックを保持したまま値を使い続けられるようにする。
/// 既にガードを保持している場合はこの関数を呼ばないこと（デッドロックする）。
async fn lock_env_and_read(key: &str) -> (tokio::sync::MutexGuard<'_, ()>, Option<String>) {
    let guard = ENV_LOCK.lock().await;
    let value = std::env::var(key).ok();
    (guard, value)
}

/// テスト専用の環境変数設定（呼び出し前に `ENV_LOCK` を保持すること）。
///
/// # Safety
/// Rust 2024 では `set_var` / `remove_var` が unsafe で、呼び出し側は
/// 「他スレッドが同時に環境変数を読まないこと」を保証する必要がある。
/// 書き手の呼び出し箇所はすべて `ENV_LOCK` を保持して直列化しており、
/// テストが直接読む場合も `lock_env_and_read` で同じロックを取得する。
/// `EXPOSE_INTERNAL_ERRORS` は起動時に解釈して `AppState` へ注入する方式へ移行済みで、
/// このロックと無関係に並列テストできる。残る per-request 読込の
/// `OIDC_COOKIE_SECURE` 等はこのロックを通らないため完全な直列化は保証できない。
fn test_set_env(key: &str, value: &str) {
    // SAFETY: 呼び出し側が ENV_LOCK を保持している（上記コメント参照）。
    unsafe { std::env::set_var(key, value) };
}

/// テスト専用の環境変数削除（呼び出し前に `ENV_LOCK` を保持すること）。
fn test_remove_env(key: &str) {
    // SAFETY: 同上。呼び出し側が ENV_LOCK を保持している。
    unsafe { std::env::remove_var(key) };
}

/// テスト用の HS256 秘密。HS256 の要件どおり 32 バイト以上にする。
const TEST_JWT_SECRET: &str = "test_secret_for_openillustration_tests";

/// テスト用の HS256 鍵。
fn test_jwt_keys() -> Arc<crate::jwt::JwtKeys> {
    Arc::new(crate::jwt::JwtKeys::from_hmac_secret(TEST_JWT_SECRET).expect("test_secret is valid"))
}

/// テスト用 HTTP クライアント。本番と同じ `crate::build_http_client` 経由で
/// `Policy::none()` を適用するため、3xx の Location 先へは到達しない。
fn test_http_client() -> reqwest::Client {
    crate::build_http_client(Duration::from_secs(30)).expect("build test HTTP client")
}

async fn generate_token(secret: &str, sub: &str) -> String {
    let claims = Claims {
        sub: sub.to_string(),
        exp: 10000000000,
        sid: None,
        iat: None,
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_ref()).unwrap(),
    )
    .unwrap()
}

async fn init_schema(db: &libsql::Connection) {
    crate::migration::run_migrations(db).await.unwrap();
}

async fn setup_app_with_db() -> (Router, Arc<libsql::Connection>) {
    setup_app_with_options(Vec::new(), Duration::from_secs(15), true).await
}

/// テスト用アプリを構築する。IPFS ゲートウェイは既定で無効にし、
/// 外部ネットワークへ接続しない。取得を検証するテストだけが
/// ローカルモックの URL テンプレートを渡す。
async fn setup_app_with_options(
    ipfs_gateways: Vec<String>,
    ipfs_timeout: Duration,
    allow_mock_auth: bool,
) -> (Router, Arc<libsql::Connection>) {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    // Insert test user first (required for FK constraint)
    db.execute("INSERT INTO users (user_hash) VALUES ('test_user')", ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g', 'Illustration', 'test_user', 'mock_checksum', 'Approved');",
        (),
    )
    .await
    .unwrap();

    let shared_state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth,
        jpki_trust_anchor: None,
        ipfs_gateways,
        ipfs_timeout,
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![HeaderValue::from_static("http://localhost:8080")],
    });

    let router = build_router(shared_state);
    (router, db)
}

/// 指定した JWT 鍵でサーバーを構築する。RS256 経路の検証に使う。
async fn setup_app_with_jwt_keys(
    jwt_keys: Arc<crate::jwt::JwtKeys>,
) -> (Router, Arc<libsql::Connection>) {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('test_user')", ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g', 'Illustration', 'test_user', 'mock_checksum', 'Approved');",
        (),
    )
    .await
    .unwrap();

    let shared_state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        http_client: test_http_client(),
        jwt_keys,
        allow_mock_auth: false,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    (build_router(shared_state), db)
}

#[derive(Default)]
struct MockVerifier {
    verification: std::sync::Mutex<Option<PaymentVerification>>,
}

#[async_trait]
impl PaymentVerifier for MockVerifier {
    async fn verify(&self, _order: &PaymentOrder) -> Result<PaymentVerification, AppError> {
        self.verification
            .lock()
            .expect("verification lock")
            .clone()
            .ok_or_else(|| AppError::Internal("verification not configured".to_string()))
    }
}

/// 検証中に注文の期限を過ぎさせ、verify 後の再判定を発火させる verifier。
/// 時刻は進めず、トランザクション外の I/O 中に `expires_at` を過去へ書き換える。
struct ExpiryAdvancingVerifier {
    db: std::sync::OnceLock<Arc<libsql::Connection>>,
    verification: PaymentVerification,
}

#[async_trait]
impl PaymentVerifier for ExpiryAdvancingVerifier {
    async fn verify(&self, order: &PaymentOrder) -> Result<PaymentVerification, AppError> {
        let db = self.db.get().ok_or_else(|| {
            AppError::Internal("ExpiryAdvancingVerifier has no database".to_string())
        })?;
        db.execute(
            "UPDATE payment_orders SET expires_at = ? WHERE order_id = ?",
            (
                "2000-01-01T00:00:00+00:00".to_string(),
                order.order_id.clone(),
            ),
        )
        .await?;
        Ok(self.verification.clone())
    }
}

/// 検証中に注文状態を書き換える verifier（CAS の回帰テスト用）。
struct RacingVerifier {
    db: Arc<libsql::Connection>,
    verification: PaymentVerification,
}

#[async_trait]
impl PaymentVerifier for RacingVerifier {
    async fn verify(&self, order: &PaymentOrder) -> Result<PaymentVerification, AppError> {
        // load_order の後に状態を変更し、CAS が無いと上書きされる状況を再現する。
        self.db
            .execute(
                "UPDATE payment_orders SET status = ? WHERE order_id = ?",
                (crate::payments::STATUS_MISMATCH, order.order_id.clone()),
            )
            .await?;
        Ok(self.verification.clone())
    }
}

/// 2 段目 CAS の回帰テスト用 verifier。
///
/// `verify()` 自体は状態を書き換えず（1 段目の CAS を必ず成功させるため）、
/// 代わりに DB トリガを仕込む。トリガは 1 段目が `DETECTED` へ更新された
/// 直後に発火して status を書き換えるため、2 段目の `WHERE status = 'DETECTED'`
/// は 0 件更新になる。これは「他ノードが DETECTED を書き換えた」状況を
/// 1 段目と 2 段目の間だけに閉じて再現するものである。
struct Stage2RacingVerifier {
    db: Arc<libsql::Connection>,
    verification: PaymentVerification,
}

#[async_trait]
impl PaymentVerifier for Stage2RacingVerifier {
    async fn verify(&self, _order: &PaymentOrder) -> Result<PaymentVerification, AppError> {
        let sql = format!(
            "CREATE TRIGGER IF NOT EXISTS stage2_race_rewrite
             AFTER UPDATE OF status ON payment_orders
             WHEN NEW.status = '{detected}' AND OLD.status <> '{detected}'
             BEGIN
                 UPDATE payment_orders
                    SET status = '{mismatch}'
                  WHERE order_id = NEW.order_id;
             END;",
            detected = crate::payments::STATUS_DETECTED,
            mismatch = crate::payments::STATUS_MISMATCH,
        );
        // 書き換え後の status は DETECTED ではないのでトリガは再帰しない。
        self.db.execute(&sql, ()).await?;
        Ok(self.verification.clone())
    }
}

async fn setup_app_with_payments(
    receiving_address: &str,
    verifier: Arc<dyn PaymentVerifier>,
) -> (Router, Arc<libsql::Connection>) {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('test_user')", ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, price)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z', 'Novel', 'test_user', 'abc', 'Approved', 1000)",
        (),
    )
    .await
    .unwrap();

    let shared_state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: true,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: Some(receiving_address.to_string()),
        payment_receiving_xpub: None,
        payment_verifier: Some(verifier),
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });

    let router = build_router(shared_state);
    (router, db)
}

/// テスト専用: BIP32 公式テストベクタ 1（シード 000102…0f）のマスター鍵から
/// `m/44'/60'/0'/0` のアカウント xpub を導く。
/// これは公開テストベクタであり実在の秘密鍵ではない（テストに実鍵を持ち込まない）。
fn test_hd_account_xpub() -> String {
    use coins_bip32::xkeys::XPriv;

    let root: XPriv = "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi"
        .parse()
        .expect("public BIP32 test vector master key parses");
    root.derive_path("m/44'/60'/0'/0")
        .expect("public test vector account derivation succeeds")
        .verify_key()
        .to_base58()
}

async fn setup_app_with_hd_payments(xpub: &str) -> (Router, Arc<libsql::Connection>) {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('test_user')", ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, price)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z', 'Novel', 'test_user', 'abc', 'Approved', 1000)",
        (),
    )
    .await
    .unwrap();

    let shared_state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: true,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: Some(xpub.to_string()),
        payment_verifier: None,
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });

    (build_router(shared_state), db)
}

async fn setup_app() -> Router {
    setup_app_with_db().await.0
}

struct MockOidcServer {
    base_url: String,
    nonce: Arc<std::sync::Mutex<Option<String>>>,
    /// 設定時は at_hash 検証の異常系テストのために ID トークンへ埋め込む値を差し替える。
    at_hash_override: Arc<std::sync::Mutex<Option<String>>>,
    /// 設定時は ID トークンを JWKS 未登録の鍵で署名する（署名検証の異常系テスト用）。
    forged_key_der: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    /// 設定時は ID トークンヘッダから kid を省略する（kid 必須検査のテスト用）。
    omit_kid: Arc<std::sync::Mutex<bool>>,
    /// 設定時は ID トークンの nbf を絶対 UNIX 時刻で上書きする（R1-19 nbf 検証用）。
    nbf_override: Arc<std::sync::Mutex<Option<usize>>>,
    /// 設定時は ID トークンから nbf クレームを省略する（Option 扱いの確認用）。
    omit_nbf: Arc<std::sync::Mutex<bool>>,
    /// 設定時は auth_time クレームを発行する（max_age 検証用）。
    auth_time: AuthTimeOverride,
    state: Arc<MockOidcState>,
    handle: tokio::task::JoinHandle<()>,
}

impl MockOidcServer {
    async fn start() -> Self {
        let signing_key =
            p256::ecdsa::SigningKey::from_slice(&[0x01u8; 32]).expect("valid p256 test scalar");
        let der = signing_key.to_pkcs8_der().unwrap();
        let encoding_key = EncodingKey::from_ec_der(der.as_bytes());
        let point = signing_key.verifying_key().to_sec1_point(false);
        let x = URL_SAFE_NO_PAD.encode(point.x().unwrap());
        let y = URL_SAFE_NO_PAD.encode(point.y().unwrap());

        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind mock OIDC server");
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let nonce = Arc::new(std::sync::Mutex::new(None));
        let at_hash_override = Arc::new(std::sync::Mutex::new(None));
        let forged_key_der = Arc::new(std::sync::Mutex::new(None));
        let omit_kid = Arc::new(std::sync::Mutex::new(false));
        let nbf_override = Arc::new(std::sync::Mutex::new(None));
        let omit_nbf = Arc::new(std::sync::Mutex::new(false));
        let auth_time = Arc::new(std::sync::Mutex::new(None));
        let state = Arc::new(MockOidcState {
            base_url: base_url.clone(),
            client_id: "test-client".to_string(),
            nonce: nonce.clone(),
            at_hash_override: at_hash_override.clone(),
            forged_key_der: forged_key_der.clone(),
            omit_kid: omit_kid.clone(),
            nbf_override: nbf_override.clone(),
            omit_nbf: omit_nbf.clone(),
            assurance: Arc::new(std::sync::Mutex::new(None)),
            auth_time: auth_time.clone(),
            encoding_key,
            jwks: json!({
                "keys": [{
                    "kty": "EC",
                    "crv": "P-256",
                    "kid": "test-kid",
                    "use": "sig",
                    "alg": "ES256",
                    "x": x,
                    "y": y,
                }]
            }),
        });
        let app = Router::new()
            .route("/jwks", axum::routing::get(mock_jwks))
            .route("/token", axum::routing::post(mock_token))
            .with_state(state.clone());
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("mock OIDC server");
        });

        Self {
            base_url,
            nonce,
            at_hash_override,
            forged_key_der,
            omit_kid,
            nbf_override,
            omit_nbf,
            auth_time,
            state,
            handle,
        }
    }

    /// 指定した追加クレームで logout token を署名する（異常系テスト用）。
    fn logout_token_with_claims(&self, extra: serde_json::Value) -> String {
        let now = chrono::Utc::now().timestamp() as usize;
        let mut claims = json!({
            "iss": self.state.base_url,
            "aud": self.state.client_id,
            "exp": now + 300,
            "iat": now,
            "jti": uuid::Uuid::new_v4().to_string(),
        });
        if let (Some(base), Some(extra)) = (claims.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("test-kid".to_string());
        encode(&header, &claims, &self.state.encoding_key).unwrap()
    }

    fn logout_token(&self, sid: &str) -> String {
        self.logout_token_with_claims(json!({
            "sid": sid,
            "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
        }))
    }

    fn logout_token_for_sub(&self, sub: &str) -> String {
        let now = chrono::Utc::now().timestamp() as usize;
        self.logout_token_for_sub_with_times(sub, now, None)
    }

    /// iat / nbf を明示して logout token を署名する（新鮮性・再送冪等テスト用）。
    /// `nbf` が None のときは nbf クレームを付与しない。
    fn logout_token_for_sub_with_times(&self, sub: &str, iat: usize, nbf: Option<usize>) -> String {
        let now = chrono::Utc::now().timestamp() as usize;
        let exp = iat.max(now) + 300;
        let mut claims = json!({
            "iss": self.state.base_url,
            "aud": self.state.client_id,
            "exp": exp,
            "iat": iat,
            "jti": uuid::Uuid::new_v4().to_string(),
            "sub": sub,
            "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
        });
        if let (Some(base), Some(nbf)) = (claims.as_object_mut(), nbf) {
            base.insert("nbf".to_string(), json!(nbf));
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("test-kid".to_string());
        encode(&header, &claims, &self.state.encoding_key).unwrap()
    }

    fn logout_token_for_sid_and_sub(&self, sid: &str, sub: &str) -> String {
        let now = chrono::Utc::now().timestamp() as usize;
        let claims = json!({
            "iss": self.state.base_url,
            "aud": self.state.client_id,
            "exp": now + 300,
            "iat": now,
            "jti": uuid::Uuid::new_v4().to_string(),
            "sid": sid,
            "sub": sub,
            "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
        });
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("test-kid".to_string());
        encode(&header, &claims, &self.state.encoding_key).unwrap()
    }
}

impl Drop for MockOidcServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

type AssuranceOverride = Arc<std::sync::Mutex<Option<(String, Vec<String>)>>>;

type AuthTimeOverride = Arc<std::sync::Mutex<Option<usize>>>;

struct MockOidcState {
    base_url: String,
    client_id: String,
    nonce: Arc<std::sync::Mutex<Option<String>>>,
    at_hash_override: Arc<std::sync::Mutex<Option<String>>>,
    forged_key_der: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    omit_kid: Arc<std::sync::Mutex<bool>>,
    /// 設定時は ID トークンの nbf を絶対 UNIX 時刻で上書きする（R1-19 nbf 検証用）。
    nbf_override: Arc<std::sync::Mutex<Option<usize>>>,
    /// 設定時は ID トークンから nbf クレームを省略する（Option 扱いの確認用）。
    omit_nbf: Arc<std::sync::Mutex<bool>>,
    /// Some の場合のみ acr/amr クレームを発行する（保証レベル検証用）。
    assurance: AssuranceOverride,
    /// Some の場合のみ auth_time クレームを発行する（max_age 検証用）。
    auth_time: AuthTimeOverride,
    encoding_key: EncodingKey,
    jwks: serde_json::Value,
}

async fn mock_jwks(State(state): State<Arc<MockOidcState>>) -> Json<serde_json::Value> {
    Json(state.jwks.clone())
}

#[derive(Deserialize)]
struct MockTokenRequest {
    code: String,
    code_verifier: String,
}

async fn mock_token(
    State(state): State<Arc<MockOidcState>>,
    Form(payload): Form<MockTokenRequest>,
) -> Json<serde_json::Value> {
    assert!(!payload.code.is_empty());
    assert!(
        payload.code_verifier.len() >= 43,
        "PKCE verifier is too short"
    );

    let nonce = state.nonce.lock().unwrap().clone().unwrap_or_default();
    let now = chrono::Utc::now().timestamp() as usize;
    let access_token = "test_access_token";
    let digest = Sha2Sha256::digest(access_token.as_bytes());
    let at_hash = state
        .at_hash_override
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| URL_SAFE_NO_PAD.encode(&digest[..16]));
    let claims = json!({
        "iss": state.base_url,
        "aud": state.client_id,
        "exp": now + 300,
        "iat": now,
        "nbf": now - 10,
        "sub": "test-ppid",
        "nonce": nonce,
        "at_hash": at_hash,
    });
    let mut claims = claims;
    // R1-19: nbf を差し替える／省略して、検証の有無を観測できるようにする。
    if *state.omit_nbf.lock().unwrap() {
        claims.as_object_mut().unwrap().remove("nbf");
    } else if let Some(nbf) = *state.nbf_override.lock().unwrap() {
        claims["nbf"] = json!(nbf);
    }
    if let Some((acr, amr)) = state.assurance.lock().unwrap().clone() {
        claims["acr"] = json!(acr);
        claims["amr"] = json!(amr);
    }
    if let Some(auth_time) = *state.auth_time.lock().unwrap() {
        claims["auth_time"] = json!(auth_time);
    }
    let mut header = Header::new(Algorithm::ES256);
    if !*state.omit_kid.lock().unwrap() {
        header.kid = Some("test-kid".to_string());
    }
    let forged_key = state
        .forged_key_der
        .lock()
        .unwrap()
        .clone()
        .map(|der| EncodingKey::from_ec_der(&der));
    let id_token = match &forged_key {
        Some(key) => encode(&header, &claims, key).unwrap(),
        None => encode(&header, &claims, &state.encoding_key).unwrap(),
    };

    Json(json!({
        "access_token": access_token,
        "id_token": id_token,
        "token_type": "Bearer",
        "expires_in": 3600,
    }))
}

async fn setup_app_with_oidc() -> (
    Router,
    Arc<crate::oidc::OidcState>,
    MockOidcServer,
    Arc<libsql::Connection>,
) {
    setup_app_with_oidc_and_age_policy(common::age::AgePolicy::default()).await
}

async fn setup_app_with_oidc_and_age_policy(
    age_policy: common::age::AgePolicy,
) -> (
    Router,
    Arc<crate::oidc::OidcState>,
    MockOidcServer,
    Arc<libsql::Connection>,
) {
    setup_app_with_oidc_age_policy_and_cookie_secure(age_policy, false).await
}

/// `OIDC_COOKIE_SECURE` 相当の設定を差し替えて OIDC アプリを組み立てる。
async fn setup_app_with_oidc_age_policy_and_cookie_secure(
    age_policy: common::age::AgePolicy,
    cookie_secure: bool,
) -> (
    Router,
    Arc<crate::oidc::OidcState>,
    MockOidcServer,
    Arc<libsql::Connection>,
) {
    let mock = MockOidcServer::start().await;
    let config = crate::oidc::OidcConfig {
        issuer: mock.base_url.clone(),
        client_id: "test-client".to_string(),
        client_secret: "test-secret".to_string(),
        redirect_uri: "http://localhost/callback".to_string(),
        authorization_endpoint: format!("{}/authorize", mock.base_url),
        token_endpoint: format!("{}/token", mock.base_url),
        jwks_uri: format!("{}/jwks", mock.base_url),
        scopes: "openid".to_string(),
        cookie_secure,
        clock_skew_secs: 60,
        required_acr: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        required_amr: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        max_auth_age_secs: std::sync::Arc::new(std::sync::Mutex::new(None)),
    };
    let oidc = Arc::new(crate::oidc::OidcState::new(config));

    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    let shared_state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: false,
        jpki_trust_anchor: None,
        ipfs_gateways: Vec::new(),
        ipfs_timeout: Duration::from_secs(15),
        ipfs_max_attempts: 1,
        payment_receiving_address: None,
        payment_receiving_xpub: None,
        payment_verifier: None,
        oidc: Some(oidc.clone()),
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy,
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![HeaderValue::from_static("http://localhost:8080")],
    });

    (build_router(shared_state), oidc, mock, db)
}
