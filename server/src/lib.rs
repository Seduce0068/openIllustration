// openIllustration Backend library
mod export;
mod jpki;
mod jwt;
mod migration;
mod network;
mod oidc;
mod payments;
mod verified_age;

// 設定診断 CLI（bin/doctor.rs）が決済 xpub の起動時検証を単一情報源で参照するための再エクスポート。
pub use payments::receiving_xpub_startup_error;

// 設定診断 CLI（bin/doctor.rs）と時刻検証で同じ定数・判定を参照するための再エクスポート。
pub use oidc::{
    CLOCK_SKEW_MAX_SECS, CLOCK_SKEW_MIN_SECS, DEFAULT_CLOCK_SKEW_SECS, MAX_AUTH_AGE_MAX_SECS,
    OidcConfigValidation, is_valid_oidc_endpoint, validate_oidc_config_with,
};

// 監査・バックアップ系 CLI（backup_db / restore_db / sign_audit_export /
// verify_audit_export / verify_backup / verify_audit_log）の argv 契約を単一情報源へ集約する。
// 各 bin に残すのは「どのフラグを取るか」の定義だけとし、値取り・秘密値拒否・
// ハイフン値拒否・unknown argument の固定文言はここで一度だけ定義する。
pub mod cli_args {
    /// 秘密値を argv で受け付けない契約の固定文言。値は一切含めない。
    pub const DATABASE_TOKEN_NOT_ACCEPTED: &str =
        "--database-token is not accepted; set DATABASE_TOKEN in the environment instead";

    /// unknown argument の固定文言（接頭辞）。引数名だけを添える。
    pub const UNKNOWN_ARGUMENT_PREFIX: &str = "unknown argument: ";

    /// 値取りの共通ヘルパ。オプション風トークン（`-` で始まる値）は値として受理せず、
    /// 値やトークンをエコーせずに `{flag} requires a value` を返す。
    /// `?Sized` を付けるのは共有ドライバが `&mut dyn Iterator` を渡すため。
    pub fn take_value<'a, I>(it: &mut I, flag: &str) -> anyhow::Result<&'a str>
    where
        I: Iterator<Item = &'a str> + ?Sized,
    {
        match it.next() {
            Some(value) if !value.starts_with('-') => Ok(value),
            _ => Err(anyhow::anyhow!("{flag} requires a value")),
        }
    }

    /// `--database-token` が argv に現れたときの固定エラー。値はエコーしない。
    pub fn database_token_error() -> anyhow::Error {
        anyhow::Error::msg(DATABASE_TOKEN_NOT_ACCEPTED)
    }

    /// 未知の引数の固定エラー。引数名以外はエコーしない。
    pub fn unknown_argument(arg: &str) -> anyhow::Error {
        anyhow::Error::msg(format!("{UNKNOWN_ARGUMENT_PREFIX}{arg}"))
    }

    /// 所有権付き引数列を保持してから借用し、bin 側のパーサへ `&[String]` を渡す。
    pub fn parse_args_from<I, T, F>(items: I, parser: F) -> anyhow::Result<T>
    where
        I: IntoIterator<Item = String>,
        F: FnOnce(&[String]) -> anyhow::Result<T>,
    {
        let owned: Vec<String> = items.into_iter().collect();
        parser(&owned)
    }

    /// argv 解釈の共通ドライバ。
    ///
    /// `--database-token` の拒否と unknown argument の固定文言をここで担う。
    /// 値取りは各 bin が [`take_value`] を呼ぶことでハイフン始まりの値拒否を共有する。
    /// どのフラグを取るかは `handle_flag` を渡す各 bin 側に残す。
    ///
    /// `handle_flag` は引数を解釈して受理したら `Ok(true)`、未知のフラグなら
    /// `Ok(false)` を返す。`Err` はそのまま伝播する
    /// （例: [`take_value`] の `{flag} requires a value`）。
    pub fn parse_str_args_with<'a, T, F>(
        items: &'a [String],
        initial: T,
        mut handle_flag: F,
    ) -> anyhow::Result<T>
    where
        F: FnMut(&mut T, &str, &mut dyn Iterator<Item = &'a str>) -> anyhow::Result<bool>,
    {
        let mut state = initial;
        let mut it = items.iter().skip(1).map(String::as_str);
        while let Some(arg) = it.next() {
            // argv は ps 等で公開される。トークン値は受け付けず、
            // エラーにも値をエコーしない（秘密値を出力しない）。
            if arg == "--database-token" {
                return Err(database_token_error());
            }
            // Err はそのまま伝播する（例: take_value の `{flag} requires a value`）。
            if !handle_flag(&mut state, arg, &mut it)? {
                return Err(unknown_argument(arg));
            }
        }
        Ok(state)
    }
}

use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, FromRef, MatchedPath, Multipart, Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    middleware::from_fn,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use common::Claims;
use libsql::{Builder, Connection};
use reqwest::Client;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tower_http::{cors::CorsLayer, timeout::TimeoutLayer, trace::TraceLayer};
use tracing::{Span, warn};
use uuid::Uuid;

/// `/metrics/client-events` が受け付けるリクエストボディの上限（1 KiB）。
const MAX_CLIENT_EVENT_BODY_BYTES: usize = 1024;

/// `BIND_ADDR` 未設定時の既定ポート。現行の `[::]:3000` と等価。
const DEFAULT_BIND_PORT: u16 = 3000;
/// 特権ポート（<1024）は起動拒否する。
const MIN_NON_PRIVILEGED_PORT: u16 = 1024;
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

/// SHA-256 を小文字 64-hex 文字列へ変換する。
/// 旧 `sha256` 便宜 crate を削除し、`sha2` + `hex` の直接利用へ置換する。
pub(crate) fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(data))
}

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Connection>,
    /// 読取専用コネクションプール。書き込み用 `db` とは別接続であり、
    /// ローカル DB の WAL モード下では書き込みトランザクションと並行して
    /// スナップショットを読める。書き込み接続を共用する構成
    /// （in-memory テスト等）ではプール側が共用である旨を持ち、
    /// 読取開始時に write_lock へフォールバックする（`begin_read_tx` 参照）。
    pub read_db: ReadDbPool,
    pub http_client: Client,
    /// JWT の署名・検証鍵。起動時に確定し、ヘッダからは選ばせない。
    pub jwt_keys: Arc<jwt::JwtKeys>,
    /// 開発用: mock_token およびゼロ署名を許可
    pub allow_mock_auth: bool,
    /// 500系レスポンスの内部詳細を公開するか。起動時に `EXPOSE_INTERNAL_ERRORS` を
    /// 解釈した値だけを保持し、リクエスト処理では環境変数を再読しない。
    pub expose_internal_errors: bool,
    /// `PINATA_JWT` の起動時解決済み値。本番相当の実トークンのみを `Some` で保持し、
    /// 未設定・非 UTF-8・空白のみ・開発用 `mock_jwt` は `None`（モック経路）へ倒す。
    /// 判定は doctor / `production_config_errors` と同じ `pinata_jwt_production_error`
    /// を共有し、リクエスト処理では環境変数を再読しない。
    pub pinata_jwt: Option<String>,
    /// IPFS ゲートウェイの URL テンプレート。`{cid}` を CID で置換する。
    /// 空の場合は取得を試みず、常に失敗する。
    pub ipfs_gateways: Vec<String>,
    /// 各 IPFS ゲートウェイへのリクエストタイムアウト。
    pub ipfs_timeout: Duration,
    /// ネットワークエラー時に各ゲートウェイを再試行する最大回数（1〜5）。
    pub ipfs_max_attempts: usize,
    /// JPYC 注文の受取アドレス。未設定時は注文作成を 501 で拒否する。
    pub payment_receiving_address: Option<String>,
    /// BIP44 派生用のアカウント階層 xpub。設定時は注文ごとの受取アドレスを派生する。
    /// 秘密拡張鍵（xprv）は保持しない（xpub のみを受け付け、xprv は起動時に拒否する）。
    pub payment_receiving_xpub: Option<String>,
    /// チェーン上の送金を検証する境界。未設定時は検証 API を 501 で拒否する。
    pub payment_verifier: Option<Arc<dyn payments::PaymentVerifier>>,
    /// OIDC/JPKI 認証の設定。未設定時は OIDC エンドポイントを 501 で拒否する。
    pub oidc: Option<Arc<oidc::OidcState>>,
    /// 失効したセッションID。ログアウト済みの JWT を即時拒否する。
    pub revoked_sessions: Arc<Mutex<HashSet<String>>>,
    /// sub 単位の失効閾値（Unix秒）。`iat <= threshold` のトークンを拒否する。
    /// back-channel logout 等で「その時点以前の全セッション」を失効させる。
    pub revoked_subs_before: Arc<Mutex<HashMap<String, usize>>>,
    /// DEC-02: 年齢判定の有効ポリシー（非秘密。公開APIで常時参照可能にする）。
    pub age_policy: common::age::AgePolicy,
    /// ADR-0004: このデプロイの運用者（JPKI 由来の user_hash）。
    /// セルフホストごとに異なるため環境変数で設定し、空なら特権操作を拒否する。
    pub moderation_operators: Arc<HashSet<String>>,
    /// グレースフル停止中フラグ。readiness が 503 を返すために使う。
    pub shutting_down: Arc<std::sync::atomic::AtomicBool>,
    /// HTTP カウンタ。テストから独立したインスタンスを注入できる。
    pub metrics: Arc<Metrics>,
    /// レート制限状態。未設定時は制限を適用しない（開発・テスト用）。
    pub rate_limit: Option<Arc<RateLimitState>>,
    /// `/auth/refresh` の Origin 完全一致検証に使う許可オリジン。
    /// `build_router` が `allowed_origins()` の結果を格納する。
    pub allowed_origins: Vec<HeaderValue>,
}

/// 読取専用コネクションプール。
///
/// libSQL の `Connection` は同時に 1 つのトランザクションしか保持できないため、
/// 読取スナップショットを並行させるには接続自体を分離する必要がある。
/// プールから接続を checkout し、ガードの Drop で返却する。返却前の接続は
/// 他の読取トランザクションへ渡らないため、1 接続 1 トランザクションが保たれる。
/// 本番（ローカルファイル DB / リモート DB）では [`ReadDbPool::separate`] で
/// 書き込み接続とは別の接続を複数用意し、WAL 下の並行読みを可能にする。
/// in-memory DB は接続ごとに別 DB になるため、テストでは書き込み接続を
/// 共用する [`ReadDbPool::single_shared`] を使い、読取側は write_lock へ
/// フォールバックして従来の直列化を維持する。
#[derive(Clone)]
pub struct ReadDbPool {
    inner: Arc<ReadDbPoolInner>,
}

struct ReadDbPoolInner {
    /// 返却済み（未使用）接続の空きスタック。checkout 中の接続は含まれない。
    free: Mutex<Vec<Arc<Connection>>>,
    /// 接続返却時に 1 人の待機者を起こす通知。
    available: tokio::sync::Notify,
    /// プール接続が書き込み接続と同一コネクションを共用する構成か。
    /// 真の場合、読取トランザクションは書き込みと直列化するため
    /// write_lock の取得が必須になる（`begin_read_tx` が参照する）。
    shares_write_connection: bool,
    /// 生成時に渡された接続の総数（checkout 中も変わらない）。
    total: usize,
}

/// プールから checkout した接続のガード。Drop で接続をプールへ返却する。
pub struct ReadDbPoolGuard {
    inner: Arc<ReadDbPoolInner>,
    connection: Option<Arc<Connection>>,
}

impl ReadDbPoolGuard {
    /// checkout した接続（返却前のみ有効な借用）。
    pub fn connection(&self) -> &Arc<Connection> {
        self.connection
            .as_ref()
            .expect("pool guard used after its connection was returned")
    }
}

impl Drop for ReadDbPoolGuard {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            if let Ok(mut free) = self.inner.free.lock() {
                free.push(connection);
            }
            self.inner.available.notify_one();
        }
    }
}

impl ReadDbPool {
    fn new(connections: Vec<Arc<Connection>>, shares_write_connection: bool) -> Self {
        assert!(
            !connections.is_empty(),
            "read pool must have at least one connection"
        );
        let total = connections.len();
        Self {
            inner: Arc::new(ReadDbPoolInner {
                free: Mutex::new(connections),
                available: tokio::sync::Notify::new(),
                shares_write_connection,
                total,
            }),
        }
    }

    /// 書き込み接続と同一コネクションを共用する単一接続プール（テスト用）。
    ///
    /// in-memory DB では別接続は別 DB として見えるため、書き込みを
    /// 確実に見せるには共用が必須である。読取トランザクションは
    /// `begin_read_tx` が write_lock 配下で開始する。
    pub fn single_shared(connection: Arc<Connection>) -> Self {
        Self::new(vec![connection], true)
    }

    /// 書き込み接続とは別の接続からなるプール（本番用）。
    ///
    /// ローカル DB では WAL により書き込みトランザクションと並行して
    /// 読め、リモート DB でも同一 Database への別接続として同様に分離できる。
    pub fn separate(connections: Vec<Arc<Connection>>) -> Self {
        Self::new(connections, false)
    }

    /// プールに登録された接続の総数。
    pub fn connection_count(&self) -> usize {
        self.inner.total
    }

    /// プール接続が書き込み接続と同一コネクションを共用する構成か。
    fn shares_write_connection(&self) -> bool {
        self.inner.shares_write_connection
    }

    /// 空き接続を 1 つ checkout する。全接続が使用中なら返却を待つ。
    pub async fn acquire(&self) -> Result<ReadDbPoolGuard, AppError> {
        loop {
            {
                let mut free = self
                    .inner
                    .free
                    .lock()
                    .map_err(|_| AppError::Internal("read pool is poisoned".to_string()))?;
                if let Some(connection) = free.pop() {
                    return Ok(ReadDbPoolGuard {
                        inner: Arc::clone(&self.inner),
                        connection: Some(connection),
                    });
                }
            }
            // 通知の取りこぼしを防ぐため、待機登録（enable）してから再確認する。
            // 返却が「空確認後・enable 前」に起きても notify_one の許可が残り、
            // enable が真を返して即座に再確認へ戻る。
            let notified = self.inner.available.notified();
            tokio::pin!(notified);
            if notified.as_mut().enable() {
                continue;
            }
            notified.await;
        }
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        // ADR-0013 P4: 最後の AppState が消える＝接続が破棄される時点で
        // canonicalize 済み DB パスをキーにしたロックエントリも回収する。
        // 他に Arc<Connection> の保持者がいれば接続はまだ生きているため残す。
        if Arc::strong_count(&self.db) == 1 {
            reclaim_db_write_lock(&self.db);
        }
    }
}

/// `Content-Length` が上限を超えるリクエストを拒否する。
/// 通常エンドポイントの本文上限（10 MiB）。ヘッダ検査と DefaultBodyLimit の
/// 単一情報源とし、片方だけの変更で境界がずれることを防ぐ。
const MAX_BODY_BYTES: u64 = 10 * 1024 * 1024;

/// axum の Multipart extractor はストリームを先に解析し 400 を返すため、
/// その前にヘッダーで拒否して適切なステータスを返す（多層防御の1段目）。
/// `/metrics/client-events` は 1 KiB 上限で、他エンドポイントより厳しい 400 を返す。
async fn reject_oversized_body(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let is_client_events = request.uri().path() == "/metrics/client-events";
    let max = if is_client_events {
        MAX_CLIENT_EVENT_BODY_BYTES as u64
    } else {
        MAX_BODY_BYTES
    };
    if let Some(length) = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        && length > max
    {
        return if is_client_events {
            // 入力を一切エコーしないため、エラーでも本文を返さない。
            StatusCode::BAD_REQUEST.into_response()
        } else {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({"error": "request body exceeds 10 MiB"})),
            )
                .into_response()
        };
    }
    next.run(request).await
}

/// レート制限キーの最大エントリ数。超過時は古いキーを掃除し、それでも
/// 上限を下回らなければ新規・既存によらず拒否する（fail-closed）。
pub const MAX_RATE_LIMIT_KEYS: usize = 10_000;

/// レート制限キーの独立 sweep 周期。`MODERATION_FINALIZE_INTERVAL_SECS`
/// （bulk の確定・purge 用、最大 3600 秒）には依存させない。
pub const RATE_LIMIT_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// IP 単位のレート制限（GCRA）と同時実行上限の状態。
/// 開発用モック認証時は `None` とし、テストからは `Some` を注入できる。
pub struct RateLimitState {
    pub limiter: governor::RateLimiter<
        String,
        governor::state::keyed::DefaultKeyedStateStore<String>,
        governor::clock::DefaultClock,
    >,
    /// 一般 API 系の同時実行セマフォ（`MAX_CONCURRENT_REQUESTS`）。
    pub api_concurrency: Arc<tokio::sync::Semaphore>,
    /// IPFS 等の外部取得系専用セマフォ（`MAX_CONCURRENT_EXTERNAL_REQUESTS`）。
    /// 外部取得はタイムアウト再試行で長時間 permit を保持し得るため、
    /// 一般 API のセマフォと分離して飢餓を防ぐ。
    pub external_fetch_concurrency: Arc<tokio::sync::Semaphore>,
    /// `limiter` が保持できるキーの上限（[`MAX_RATE_LIMIT_KEYS`]）。
    pub max_keys: usize,
}

impl RateLimitState {
    pub fn new(
        limiter: governor::RateLimiter<
            String,
            governor::state::keyed::DefaultKeyedStateStore<String>,
            governor::clock::DefaultClock,
        >,
        api_concurrency_permits: usize,
        external_fetch_concurrency_permits: usize,
    ) -> Self {
        Self {
            limiter,
            api_concurrency: Arc::new(tokio::sync::Semaphore::new(api_concurrency_permits)),
            external_fetch_concurrency: Arc::new(tokio::sync::Semaphore::new(
                external_fetch_concurrency_permits,
            )),
            max_keys: MAX_RATE_LIMIT_KEYS,
        }
    }
}

/// 数値系 env の受理範囲。起動時警告（`numeric_env_value_in_range`）と実パーサが
/// 同じ定数を参照し、片方だけの変更で境界がずれることを防ぐ（単一情報源）。
const RATE_LIMIT_PER_MIN_BOUNDS: (u32, u32) = (1, 600);
const MAX_CONCURRENT_REQUESTS_BOUNDS: (usize, usize) = (1, 256);
const IPFS_TIMEOUT_BOUNDS: (u64, u64) = (1, 300);
const IPFS_MAX_ATTEMPTS_BOUNDS: (usize, usize) = (1, 5);
const OIDC_HTTP_TIMEOUT_BOUNDS: (u64, u64) = (1, 60);
const GRACEFUL_DRAIN_TIMEOUT_BOUNDS: (u64, u64) = (1, 300);
const MODERATION_FINALIZE_INTERVAL_BOUNDS: (u64, u64) = (30, 3600);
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

/// 軽量メトリクス。テストから注入できるよう `AppState` に保持する。
#[derive(Default)]
pub struct Metrics {
    pub requests: std::sync::atomic::AtomicU64,
    pub errors: std::sync::atomic::AtomicU64,
    /// クライアントが中立化した危険 URL の件数。URL 本文自体は保持しない。
    pub neutralized_urls: std::sync::atomic::AtomicU64,
    /// クライアント側の未捕捉例外件数（event/count のみ・機微情報は保持しない）。
    pub ui_error_events: std::sync::atomic::AtomicU64,
    /// 失効確定後の未使用リフレッシュトークン消費失敗数。
    pub token_cleanup_failures: std::sync::atomic::AtomicU64,
    /// 孤立ピン補償（unpin）の失敗数。CID やトークンは保持しない。
    pub unpin_compensation_failures: std::sync::atomic::AtomicU64,
    /// 周期 finalizer の tick 実行回数。
    pub finalizer_ticks: std::sync::atomic::AtomicU64,
    /// finalizer / 周期 purge が回収・確定したレコード件数。値や CID は保持しない。
    pub finalizer_processed: std::sync::atomic::AtomicU64,
    /// write_lock がビジーで回収をスキップした回数。
    pub finalizer_lock_busy: std::sync::atomic::AtomicU64,
    /// purge / 自動確定が失敗した回数。
    pub finalizer_failures: std::sync::atomic::AtomicU64,
    /// ADR-0013 P4: 旧失効閾値の削除に失敗し、閾値を残したまま警告へ格下げした回数。
    pub revocation_clear_failures: std::sync::atomic::AtomicU64,
    /// 直近の回収処理が成功した時刻（Unix秒）。未実行なら 0。
    pub finalizer_last_success_secs: std::sync::atomic::AtomicU64,
    /// 直近の周期 tick で観測したレート制限キー数（IP キーの単調増加監視用）。
    pub rate_limiter_keys: std::sync::atomic::AtomicU64,
    /// レート制限キー回収 sweep の実行回数。
    pub rate_limiter_sweeps: std::sync::atomic::AtomicU64,
}

/// レート制限キーを決定する。
///
/// `network::ipv6_only_middleware`（本ミドルウェアより外側）が
/// `X-Forwarded-For` を解決して extensions に格納したクライアント IP を優先する。
/// 未設定時は接続元ピアを使う（network が動かない経路のフォールバック）。
fn rate_limit_key(peer: std::net::IpAddr, request: &axum::extract::Request) -> String {
    let ip = request
        .extensions()
        .get::<std::net::IpAddr>()
        .copied()
        .unwrap_or(peer);
    rate_limit_key_for_ip(ip)
}

/// IPv6 は /64 プレフィックスへマスクしてキーを作る。
///
/// /128 のままでは、同一 /64 を割り当てられたクライアントが末尾を
/// 回転させるだけで新しいバケットを無制限に得られる（レート制限
/// バイパス）うえ、キーマップが単調に増え続ける。/64 は ISP 等の
/// 標準割当て単位であり、同一加入者内でのサフィックス回転を無効化
/// する。トレードオフとして同一 /64 の正当な複数クライアントは
/// バケットを共有する。IPv4 は従来どおり /32 文字列とする。
/// mapped / compatible 形式は IPv4 へ正規化してから判定する。
fn rate_limit_key_for_ip(ip: std::net::IpAddr) -> String {
    match network::canonical_ip(ip) {
        std::net::IpAddr::V6(v6) => {
            const IPV6_RATE_LIMIT_KEY_MASK: u128 = u128::MAX << 64;
            std::net::IpAddr::V6(std::net::Ipv6Addr::from(
                u128::from(v6) & IPV6_RATE_LIMIT_KEY_MASK,
            ))
            .to_string()
        }
        v4 => v4.to_string(),
    }
}

/// キー数が上限以上なら古いキーを掃除し、それでも上限を下回らなければ
/// `true`（拒否）を返す。キー値そのものはログ・メトリクスへ出さない。
fn rate_limit_key_cap_exceeded(limit: &RateLimitState, metrics: &Metrics) -> bool {
    if limit.limiter.len() < limit.max_keys {
        return false;
    }
    sweep_rate_limiter_keys(Some(limit), metrics);
    limit.limiter.len() >= limit.max_keys
}

/// 外部取得系（IPFS ゲートウェイ取得・Pinata ピン留め）を伴うリクエストか。
///
/// - `GET|HEAD /content/{cid}`: `get_content` が IPFS ゲートウェイを
///   順に試行する（長時間 permit を保持し得る）。
/// - `POST /content/upload`: `upload_content` が Pinata へピンを作る。
///
/// `/content/{cid}/audit|favorite|support` と一覧 `GET /content` は
/// DB のみの処理のため一般 API 系に分類する。
fn is_external_fetch_request(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    if path == "/content/upload" {
        return *method == Method::POST;
    }
    if *method != Method::GET && *method != Method::HEAD {
        return false;
    }
    let mut segments = path.trim_start_matches('/').split('/');
    matches!((segments.next(), segments.next(), segments.next()), (Some("content"), Some(cid), None) if !cid.is_empty())
}

/// リクエスト種別に応じた同時実行セマフォを選ぶ。
fn concurrency_semaphore<'a>(
    limit: &'a RateLimitState,
    method: &axum::http::Method,
    path: &str,
) -> &'a Arc<tokio::sync::Semaphore> {
    if is_external_fetch_request(method, path) {
        &limit.external_fetch_concurrency
    } else {
        &limit.api_concurrency
    }
}

/// IP 単位のレート制限と同時実行上限を適用するミドルウェア。
/// 監視用の /health, /ready, /metrics は除外する。
async fn rate_limit_middleware(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(limit) = state.rate_limit.as_ref() else {
        return next.run(request).await;
    };
    // CORS プリフライトはレートを消費しない（CorsLayer はより外側で短絡する）。
    if request.method() == axum::http::Method::OPTIONS {
        return next.run(request).await;
    }
    let path = request.uri().path();
    if matches!(path, "/health" | "/ready" | "/metrics") {
        return next.run(request).await;
    }
    if rate_limit_key_cap_exceeded(limit, &state.metrics) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "rate limit exceeded" })),
        )
            .into_response();
    }
    if limit
        .limiter
        .check_key(&rate_limit_key(peer.ip(), &request))
        .is_err()
    {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "rate limit exceeded" })),
        )
            .into_response();
    }
    let semaphore = concurrency_semaphore(limit, request.method(), path).clone();
    let Ok(permit) = semaphore.try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "too many concurrent requests" })),
        )
            .into_response();
    };
    let response = next.run(request).await;
    drop(permit);
    response
}

/// 全レスポンスへ最小限のセキュリティヘッダを付与する。
/// MIME スニッフィング防止（nosniff）と、ブラウザがユーザー投稿を
/// フレーム内へ埋め込むことを防ぐ X-Frame-Options（DENY）、および
/// API レスポンスへ実害のない CSP（既定全拒否・base-uri / form-action /
/// frame-ancestors を 'none' に固定）を付与する。HTML 配信の CSP は
/// 配信側担当とし、ここでは API レスポンスにのみ適用する。
async fn security_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    // 機微な API レスポンスをブラウザ／中間キャッシュへ保存させない。
    // 監視用の 3 パスはスクレイプ用途のため除外する。
    let is_monitoring = matches!(request.uri().path(), "/health" | "/ready" | "/metrics");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if !headers.contains_key("X-Content-Type-Options") {
        headers.insert(
            "X-Content-Type-Options",
            HeaderValue::from_static("nosniff"),
        );
    }
    if !headers.contains_key("X-Frame-Options") {
        headers.insert("X-Frame-Options", HeaderValue::from_static("DENY"));
    }
    if !headers.contains_key("Content-Security-Policy") {
        headers.insert(
            "Content-Security-Policy",
            HeaderValue::from_static(
                "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
        );
    }
    // R2-SERVER: 認証済み機微 API のレスポンスは保存しない。
    // /me/export は個別に no-store を付与済みなので上書きせず、
    // 二重挿入も contains_key で防ぐ（ミドルウェアは CORS 内外の2段で走る）。
    if !is_monitoring && !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// リクエストごとの相関 ID。`Request::extensions` と task-local の両方に格納する。
#[derive(Clone, Copy, Debug)]
pub(crate) struct RequestId(pub(crate) Uuid);

tokio::task_local! {
    /// 現在処理中のリクエスト相関 ID。Internal エラーログから参照する。
    static REQUEST_ID: Uuid;
}

/// 相関 ID のレスポンスヘッダ名（大小文字を問わず比較される）。
const REQUEST_ID_HEADER: &str = "x-request-id";

/// 全レスポンスへ `x-request-id` を付与し、機微値を含まないアクセスログを JSON で出力する。
///
/// ログ項目は method / （テンプレート化した）path / status / duration_ms / request_id に限定し、
/// 生クエリ・生 CID・トークンは一切記録しない。`observe_metrics` の内側・CorsLayer の
/// 外側に置くため、プリフライトや内側ミドルウェアの短絡レスポンスにもヘッダが付く。
async fn request_id_and_access_log(
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let request_id = Uuid::new_v4();
    let method = request.method().clone();
    // ルーティング済みならテンプレートパス（例: /content/{cid}）を使い、生 CID を出さない。
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_owned())
        // 未マッチ経路（404 等）は攻撃者が制御する生パスをログへ流さない。
        .unwrap_or_else(|| "unmatched".to_owned());

    request.extensions_mut().insert(RequestId(request_id));
    // extensions に格納した値をヘッダの正規ソースとして使う（task-local との不一致を検出）。
    let header_request_id = request
        .extensions()
        .get::<RequestId>()
        .map(|value| value.0)
        .unwrap_or(request_id);
    debug_assert_eq!(header_request_id, request_id);

    let started = Instant::now();
    let mut response = REQUEST_ID
        .scope(request_id, async { next.run(request).await })
        .await;
    let status = response.status();
    tracing::info!(
        method = %method,
        path = %path,
        status = u64::from(status.as_u16()),
        duration_ms = started.elapsed().as_millis() as u64,
        request_id = %request_id,
        "access"
    );
    response.headers_mut().insert(
        REQUEST_ID_HEADER,
        HeaderValue::from_str(&header_request_id.to_string())
            .expect("UUID string is always a valid header value"),
    );
    response
}

/// TraceLayer の `on_response` コールバック。スパンの status のみを記録し、
/// 追加のログイベントは出さない（アクセスログは上記ミドルウェアが担当）。
fn record_response_status(response: &axum::response::Response, _latency: Duration, span: &Span) {
    span.record("status", u64::from(response.status().as_u16()));
}

/// リクエスト数と 4xx/5xx 応答数を記録するミドルウェア。
/// Router の最も外側に積むことで、CorsLayer が短絡する OPTIONS 204 や
/// 内側のミドルウェアが返す 429 / 403 / 413 も取りこぼさず計上する。
async fn observe_metrics(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    // 監視用の /health, /ready, /metrics は GET スクレイプだけを除外する。
    // 非 GET（例: POST /metrics の 405）はスクレイプではないため requests / errors へ残す。
    // /ready の 503（readiness 障害）も GET スクレイプとして除外され errors から消えるが、
    // readiness の状態は /ready のレスポンス自体で監視する（新規メトリクスは追加しない）。
    if request.method() == axum::http::Method::GET
        && matches!(request.uri().path(), "/health" | "/ready" | "/metrics")
    {
        return next.run(request).await;
    }
    state
        .metrics
        .requests
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let response = next.run(request).await;
    if response.status().is_client_error() || response.status().is_server_error() {
        state
            .metrics
            .errors
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    response
}

/// Prometheus 形式の最小化されたメトリクス（外部クレートなし）。
pub async fn metrics(State(state): State<Arc<AppState>>) -> Response {
    let mut body = format!(
        "# HELP openillustration_http_requests_total Total HTTP requests.\n\
         # TYPE openillustration_http_requests_total counter\n\
         openillustration_http_requests_total {}\n\
         # HELP openillustration_http_errors_total Total 4xx/5xx HTTP responses.\n\
         # TYPE openillustration_http_errors_total counter\n\
         openillustration_http_errors_total {}\n\
         # HELP openillustration_neutralized_urls_total Total neutralized dangerous URLs reported by clients.\n\
         # TYPE openillustration_neutralized_urls_total counter\n\
         openillustration_neutralized_urls_total {}\n\
         # HELP openillustration_client_ui_errors_total Total client-side uncaught error events reported by clients.
\
         # TYPE openillustration_client_ui_errors_total counter
\
         openillustration_client_ui_errors_total {}\n\
         # HELP openillustration_token_cleanup_failures_total Total post-revocation refresh token cleanup failures.
\
         # TYPE openillustration_token_cleanup_failures_total counter
\
         openillustration_token_cleanup_failures_total {}\n\
         # HELP openillustration_unpin_compensation_failures_total Total failed unpin compensations.
\
         # TYPE openillustration_unpin_compensation_failures_total counter
\
         openillustration_unpin_compensation_failures_total {}\n\
         # HELP openillustration_finalizer_ticks_total Total moderation finalizer tick executions.\n\
         # TYPE openillustration_finalizer_ticks_total counter\n\
         openillustration_finalizer_ticks_total {}\n\
         # HELP openillustration_finalizer_processed_total Total records processed by the finalizer and periodic purges.\n\
         # TYPE openillustration_finalizer_processed_total counter\n\
         openillustration_finalizer_processed_total {}\n\
         # HELP openillustration_finalizer_lock_busy_total Total purge/finalize runs skipped due to a busy write lock.\n\
         # TYPE openillustration_finalizer_lock_busy_total counter\n\
         openillustration_finalizer_lock_busy_total {}\n\
         # HELP openillustration_finalizer_failures_total Total failed purge/finalize operations.\n\
         # TYPE openillustration_finalizer_failures_total counter\n\
         openillustration_finalizer_failures_total {}\n\
         # HELP openillustration_finalizer_last_success_timestamp_seconds Unix timestamp of the last successful finalizer/purge run.\n\
         # TYPE openillustration_finalizer_last_success_timestamp_seconds gauge\n\
         openillustration_finalizer_last_success_timestamp_seconds {}\n\
         # HELP openillustration_revocation_clear_failures_total Total failed superseded revocation threshold deletions.\n\
         # TYPE openillustration_revocation_clear_failures_total counter\n\
         openillustration_revocation_clear_failures_total {}\n",
        state
            .metrics
            .requests
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .errors
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .neutralized_urls
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .ui_error_events
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .token_cleanup_failures
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .unpin_compensation_failures
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .finalizer_ticks
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .finalizer_processed
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .finalizer_lock_busy
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .finalizer_failures
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .finalizer_last_success_secs
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .revocation_clear_failures
            .load(std::sync::atomic::Ordering::Relaxed),
    );
    // R2-SERVER: レート制限キーの単調増加を監視するためのゲージと sweep 回数。
    // 既存の format! 本文は変更せず、ここで追記して Prometheus 形式を維持する。
    use std::fmt::Write as _;
    write!(
        body,
        "# HELP openillustration_rate_limiter_keys Number of rate limiter keys observed at the latest periodic sweep.
# TYPE openillustration_rate_limiter_keys gauge
openillustration_rate_limiter_keys {}
# HELP openillustration_rate_limiter_sweeps_total Total periodic rate limiter key reclamation sweeps.
# TYPE openillustration_rate_limiter_sweeps_total counter
openillustration_rate_limiter_sweeps_total {}
",
        state
            .metrics
            .rate_limiter_keys
            .load(std::sync::atomic::Ordering::Relaxed),
        state
            .metrics
            .rate_limiter_sweeps
            .load(std::sync::atomic::Ordering::Relaxed),
    )
    .expect("writing metrics to a String cannot fail");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        body,
    )
        .into_response()
}

/// `POST /metrics/client-events` のペイロード。
///
/// URL 本文や利用者識別子は受け取らず、`event` と `count` だけを扱う。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientEventPayload {
    event: String,
    #[serde(default = "default_client_event_count")]
    count: u32,
}

fn default_client_event_count() -> u32 {
    1
}

/// クライアントが中立化した危険 URL の件数を集計する。
///
/// 匿名リクエストを受け付け、URL 本文・IP・User-Agent を記録もログ出力もしない。
/// 成功時は本文なしの 204、不正入力時は本文なしの 400 を返す。
pub async fn client_events(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
) -> Response {
    // DefaultBodyLimit(10 MiB) に依存せず、このエンドポイント専用の上限で読む。
    let bytes = match axum::body::to_bytes(request.into_body(), MAX_CLIENT_EVENT_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let payload: ClientEventPayload = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    // event/count のみを受け付ける（URL・IP・User-Agent は送らない既存契約を維持）。
    // ADR-0013 P4: クライアント例外観測の ui_error もホワイトリストへ追加する。
    if !(1..=1000).contains(&payload.count) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // count は互換のため1..=1000を受け入れるが、加算は1リクエストにつき1。
    match payload.event.as_str() {
        "neutralized_url" => {
            state
                .metrics
                .neutralized_urls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        "ui_error" => {
            state
                .metrics
                .ui_error_events
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    }
    StatusCode::NO_CONTENT.into_response()
}

/// 発行時の iat と旧失効閾値を DB 正本から読む（ADR-0013 P4）。
/// 他インスタンスの BAN/back-channel logout やメモリキャッシュ poison 後も、
/// DB に残った閾値を基準に iat を採番し、発行直後の 401 を防ぐ。
pub(crate) async fn issued_iat_from_db(
    db: &libsql::Connection,
    sub: &str,
    now_ts: usize,
) -> Result<(usize, Option<usize>), AppError> {
    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = ?",
            [sub.to_string()],
        )
        .await?;
    let old = rows
        .next()
        .await?
        .map(|row| -> Result<usize, AppError> { Ok(row.get::<i64>(0)? as usize) })
        .transpose()?;
    drop(rows);
    let iat = match old {
        Some(threshold) => std::cmp::max(now_ts, threshold.saturating_add(1)),
        None => now_ts,
    };
    Ok((iat, old))
}

/// libSQL のローカル接続は同時に 1 つの `BEGIN` しか保持できない。
///
/// ADR-0013 P4: ロック識別子は接続ポインタではなく DB ファイルの canonicalize 済みパス。
/// これにより同一 DB を別 Arc/別接続から開いた場合も同じロックを共有できる。
/// 本アプリは 1 プロセス 1 接続（Arc<Connection> を AppState で共有）を前提とする。
static DB_WRITE_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<std::path::PathBuf, Arc<tokio::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// 接続ポインタ → canonicalize 済み DB パスの逆引き。接続破棄時の回収に使う。
static DB_LOCK_PATHS: std::sync::LazyLock<std::sync::Mutex<HashMap<usize, std::path::PathBuf>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// 接続が指す DB パスを `PRAGMA database_list` から取得し canonicalize する。
/// リモート DSN / in-memory でファイルパスが無い場合は固定の疑似パスへ倒す。
async fn db_lock_path(db: &Connection) -> Result<std::path::PathBuf, AppError> {
    let mut rows = db.query("PRAGMA database_list", ()).await?;
    let file = match rows.next().await? {
        Some(row) => row.get::<Option<String>>(2)?,
        None => None,
    };
    drop(rows);
    match file.filter(|path| !path.is_empty()) {
        Some(path) => {
            Ok(std::fs::canonicalize(&path).unwrap_or_else(|_| std::path::PathBuf::from(&path)))
        }
        // ファイルを持たない接続（in-memory / リモート）は DB パスが無いため、
        // 接続ごとの疑似パスへ倒す（別 DB を誤って直列化しない）。
        None => Ok(std::path::PathBuf::from(format!(
            ":memory:{}",
            db as *const Connection as usize
        ))),
    }
}

/// 指定接続に対応する書き込みロックを返す。
/// パスは最初の呼び出しで解決して逆引きへ登録し、以後は同一パスのロックを共有する。
/// poison 時は panic させず `AppError::Internal` として呼び出し側へ伝播する。
pub async fn write_lock(db: &Connection) -> Result<Arc<tokio::sync::Mutex<()>>, AppError> {
    let pointer = db as *const Connection as usize;
    let key = {
        let paths = DB_LOCK_PATHS
            .lock()
            .map_err(|_| AppError::Internal("write lock path table is poisoned".to_string()))?;
        paths.get(&pointer).cloned()
    };
    let key = match key {
        Some(key) => key,
        None => {
            let resolved = db_lock_path(db).await?;
            let mut paths = DB_LOCK_PATHS
                .lock()
                .map_err(|_| AppError::Internal("write lock path table is poisoned".to_string()))?;
            paths
                .entry(pointer)
                .or_insert_with(|| resolved.clone())
                .clone()
        }
    };
    let mut locks = DB_WRITE_LOCKS
        .lock()
        .map_err(|_| AppError::Internal("write lock table is poisoned".to_string()))?;
    Ok(Arc::clone(
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    ))
}

/// 接続が破棄されたときにロックテーブルのエントリを回収する。
/// 同じパスを使用中の別接続があればロックは残す（単一 Connection 前提だが安全側）。
pub fn reclaim_db_write_lock(db: &Connection) {
    let pointer = db as *const Connection as usize;
    let removed = DB_LOCK_PATHS
        .lock()
        .ok()
        .and_then(|mut paths| paths.remove(&pointer));
    let Some(path) = removed else {
        return;
    };
    let still_used = DB_LOCK_PATHS
        .lock()
        .map(|paths| paths.values().any(|candidate| candidate == &path))
        .unwrap_or(true);
    if !still_used && let Ok(mut locks) = DB_WRITE_LOCKS.lock() {
        locks.remove(&path);
    }
}

/// ロックを保持したままトランザクションを開始する（AppError を返す版）。
///
/// すべての書き込みはこの関数を通す。共有 `Connection` で `BEGIN` を保持できるのは
/// 1 つだけなので、`BEGIN` の前に `write_lock` を取得し、コミット後にガードを
/// ドロップしてロックを解放する。ガードを先に落とすと次の書き込みが
/// このトランザクションへ取り込まれるため、順序を逆転させないこと。
async fn begin_write_tx_sql(
    db: &Connection,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, libsql::Transaction), AppError> {
    let guard = write_lock(db).await?.lock_owned().await;
    begin_write_tx_sql_with_guard(db, guard)
        .await
        .map_err(|e| AppError::Internal(format!("Transaction start failed: {}", e)))
}

/// 取得済みの write_lock ガードを保持したまま `BEGIN` する。
/// 周期 purge では「ロック取得だけをタイムアウト付きで待ち、SQL は完了まで待つ」ために使う。
async fn begin_write_tx_sql_with_guard(
    db: &Connection,
    guard: tokio::sync::OwnedMutexGuard<()>,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, libsql::Transaction), libsql::Error> {
    let tx = db.transaction().await?;
    Ok((guard, tx))
}

/// purge / 自動確定の共通 write_lock 取得。
/// `Some(wait)` のときだけロック取得をタイムアウトし、ビジーなら `Ok(None)` でスキップを返す。
/// `None` は呼び出し側が上限を設けない場合（公開 API の通し実行）に限り完了まで待つ。
/// SQL 実行はこの関数の外側でタイムアウトなしで行う。
async fn acquire_purge_lock(
    db: &Connection,
    wait: Option<Duration>,
) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, AppError> {
    let lock = write_lock(db).await?;
    let guard = match wait {
        Some(wait) => match tokio::time::timeout(wait, lock.lock_owned()).await {
            Ok(guard) => guard,
            Err(_) => return Ok(None),
        },
        None => lock.lock_owned().await,
    };
    Ok(Some(guard))
}

/// `begin_write_tx_sql` の公開 API ラッパー。poison を含むロック取得失敗は
/// すでに `AppError::Internal` として伝播済みであり、ここでは再ラップしない。
/// ガードは戻り値に保持させ、コミット後にドロップする。
pub(crate) async fn begin_write_tx(
    db: &Connection,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, libsql::Transaction), AppError> {
    begin_write_tx_sql(db).await
}

/// 読取専用接続で `BEGIN DEFERRED` の単一スナップショットを開始する。
///
/// 本番の分離プールでは write_lock（`DB_WRITE_LOCKS`）を取得しないため、
/// 書き込みトランザクション実行中でも WAL の旧スナップショットを読める。
/// 書き込み接続を共用する構成（in-memory テスト等）では同一接続上に
/// トランザクションが 1 つしか保持できないため、従来どおり write_lock
/// 配下でのみ開始する（その場合だけ書き込み完了を待つ）。
/// ガード類はフィールド宣言順にドロップされるため、`tx` を先に宣言し、
/// ロールバック／コミット完了前に接続とロックを先に解放しない。
pub(crate) struct ReadSnapshotTx {
    tx: libsql::Transaction,
    _pool_guard: ReadDbPoolGuard,
    _write_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl ReadSnapshotTx {
    /// 読み取りのみのトランザクションを明示的に終了する。
    /// 途中のクエリが `?` で早期 return した場合は Drop が ROLLBACK する。
    pub(crate) async fn commit(self) -> Result<(), AppError> {
        self.tx
            .commit()
            .await
            .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))
    }
}

impl std::ops::Deref for ReadSnapshotTx {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

pub(crate) async fn begin_read_tx(state: &AppState) -> Result<ReadSnapshotTx, AppError> {
    let pool_guard = state.read_db.acquire().await?;
    let write_guard = if state.read_db.shares_write_connection() {
        Some(write_lock(&state.db).await?.lock_owned().await)
    } else {
        None
    };
    let tx = pool_guard
        .connection()
        .transaction_with_behavior(libsql::TransactionBehavior::Deferred)
        .await?;
    Ok(ReadSnapshotTx {
        tx,
        _pool_guard: pool_guard,
        _write_guard: write_guard,
    })
}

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
    static EXPOSE_INTERNAL_ERRORS: bool;
}

/// `IntoResponse` が参照する公開フラグ。ミドルウェア未適用時は安全側の `false`。
/// 環境変数は一切読まない（起動時に解釈した注入値だけを参照する）。
fn injected_expose_internal_errors() -> bool {
    EXPOSE_INTERNAL_ERRORS
        .try_with(|value| *value)
        .unwrap_or(false)
}

/// 500系レスポンスのボディを決定する。詳細は常にログへ出し、公開は注入値にのみ従う。
/// `expose_internal_errors` は起動時に解釈され `AppState` から注入された値である。
fn internal_error_body(details: String, expose_internal_errors: bool) -> String {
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
async fn inject_expose_internal_errors(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    EXPOSE_INTERNAL_ERRORS
        .scope(state.expose_internal_errors, next.run(request))
        .await
}

use jsonwebtoken::encode;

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

#[derive(Serialize, Deserialize)]
pub struct Oid4vpRequest {
    pub nonce: String,
    pub presentation_definition_uri: String,
}

#[derive(Serialize, Deserialize)]
pub struct VerifyRequest {
    pub presentation_token: String,
    /// 開発用モック認証で `/auth/login` が発行した nonce。単回消費。
    #[serde(default)]
    pub nonce: Option<String>,
    pub public_key_der: Option<Vec<u8>>,
    /// VC から取得した生年月日 (YYYY-MM-DD)
    pub birth_date: Option<String>,
    /// ISO 3166-1 alpha-2 国コード
    pub country_code: Option<String>,
    /// 所有証明（PoP）。省略時は従来どおり検証せず受理する（opt-in）。
    /// 結線は開発用モック経路のみで、実証明書経路には適用しない。
    /// `ProofOfPossession` は Deserialize のみのため、Serialize ではスキップする
    /// （デシリアライズは `default` で従来 JSON と互換）。
    #[serde(default, skip_serializing)]
    pub proof_of_possession: Option<jpki::ProofOfPossession>,
    /// DEC-01: 署名付き年齢属性（mock 認証時のみ受理）。
    /// 自己申告の `birth_date` / `country_code` は信頼属性として扱わない。
    #[serde(default, skip_serializing)]
    pub verified_claims: Option<verified_age::VerifiedAgeClaims>,
}

#[derive(Serialize, Deserialize)]
pub struct VerifyResponse {
    pub authorized: bool,
    pub user_hash: Option<String>,
    pub token: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ContentMeta {
    pub cid: String,
    pub checksum: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub status: String,
    pub price: i64,
    /// 既存行は migration 011 の既定値により空文字列になる。
    pub title: String,
    pub description: String,
    /// DB ではカンマ区切りの TEXT。API では文字列配列として返す。
    pub tags: Vec<String>,
    /// 一覧取得時に、現在のユーザーがお気に入り登録しているかを設定する。
    /// 旧 JSON にこの項目が無い場合は serde の既定値 false として読む。
    #[serde(default)]
    pub is_favorite: bool,
}

#[derive(Serialize, Deserialize)]
pub struct TransactionResponse {
    pub tx_id: i64,
    pub cid: String,
    pub sender_hash: String,
    pub receiver_hash: String,
    pub amount: i64,
    pub tx_hash: String,
    pub created_at: String,
}

// Governance structures
#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub report_id: i64,
    pub target_cid: String,
    pub reason: String,
    pub status: String, // 'Pending', 'Approved', 'Rejected'
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Vote {
    pub report_id: i64,
    pub juror_hash: String,
    pub result: String, // 'Approve', 'Reject'
    pub signature: Vec<u8>,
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
fn init_tracing() {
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

// instance.lock の解析・生存判定は common へ集約した単一情報源を再エクスポートする。
// 既存の `crate::parse_instance_lock` 参照と instance_lock_tests (super::) を壊さない。
pub use common::instance_lock::{
    instance_lock_owner_alive, parse_instance_lock, read_proc_starttime,
};

/// PID と starttime を1回の書き込みでロックファイルへ記録する。
fn write_instance_lock(file: &mut std::fs::File) -> anyhow::Result<()> {
    use std::io::Write;

    let pid = std::process::id();
    let contents = match read_proc_starttime(pid) {
        Some(starttime) => format!("{pid}\n{starttime}\n"),
        None => format!("{pid}\n"),
    };
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// 単一ライター用のロックファイルを原子的に取得する。
fn acquire_instance_lock(lock_path: &str) -> anyhow::Result<()> {
    use std::fs::OpenOptions;

    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)
    {
        Ok(mut file) => {
            if let Err(error) = write_instance_lock(&mut file) {
                // PID 不明のロックを残すと次回起動が fail-closed で拒否されるため、
                // 作成したファイルを片付けてから失敗を返す。
                drop(file);
                if let Err(cleanup_error) = std::fs::remove_file(lock_path) {
                    // 不完全ロックが残ると次回起動が fail-closed で拒否されるため、
                    // 回収 failure をログへ残す（元のエラーは維持する）。
                    tracing::warn!(
                        "failed to remove incomplete instance lock {}: {}",
                        lock_path,
                        cleanup_error
                    );
                }
                Err(error)
            } else {
                Ok(())
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            // 読取失敗は内容不明＝所有者確認不能なので、stale とみなさず起動を拒否する（fail-closed）。
            // エラー文言には lock_path と I/O 原因のみを含め、秘密情報は出さない。
            let contents = std::fs::read_to_string(lock_path).map_err(|error| {
                anyhow::anyhow!("failed to read instance lock (lock: {lock_path}): {error}")
            })?;
            let (stale_pid, stale_starttime) = parse_instance_lock(&contents);
            if stale_pid == 0 {
                // PID が読めない壊れ内容は所有者を識別できないため、stale 回収の対象にしない。
                anyhow::bail!(
                    "instance lock has no identifiable owner (lock: {lock_path}); refusing to treat as stale"
                );
            }
            if instance_lock_owner_alive(stale_pid, stale_starttime) {
                anyhow::bail!(
                    "another server instance appears to be running (lock: {lock_path}, pid: {stale_pid})"
                );
            }
            // TOCTOU 対策: stale と判定した直後に再読込し、最初に読んだ (PID, starttime)
            // と一致するときだけ削除する。再読込が失敗した場合も内容が変わった場合も
            // 削除せず失敗する（fail-closed）。
            let still_stale = match std::fs::read_to_string(lock_path) {
                Ok(current) => parse_instance_lock(&current) == (stale_pid, stale_starttime),
                Err(error) => {
                    anyhow::bail!("failed to re-read instance lock (lock: {lock_path}): {error}")
                }
            };
            if !still_stale {
                anyhow::bail!("instance lock changed while acquiring (lock: {lock_path}); retry");
            }
            std::fs::remove_file(lock_path)?;
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(lock_path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    anyhow::bail!(
                        "another server instance acquired the lock first (lock: {lock_path})"
                    );
                }
                Err(error) => return Err(error.into()),
            };
            write_instance_lock(&mut file)
        }
        Err(error) => Err(error.into()),
    }
}

/// `instance.lock` のエラー経路確実削除ガード。
///
/// ロック取得後に migration / FK 検査 / 設定検証などで `?` 早期 return しても、
/// Drop がロックファイルを削除する（成功経路は既存の明示削除を維持し、
/// `disarm()` で二重削除を避ける）。これにより設定エラーで起動失敗しても
/// 部分適用 DB/ロックが残らないことを保証する。
struct InstanceLockGuard {
    path: Option<String>,
}

impl InstanceLockGuard {
    fn new(path: String) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for InstanceLockGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path
            && let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                "Failed to remove instance lock file {} on error path: kind={:?}, error={}",
                path,
                error.kind(),
                error
            );
        }
    }
}

#[cfg(test)]
mod instance_lock_tests {
    use super::{parse_instance_lock, read_proc_starttime};

    #[test]
    fn parse_instance_lock_supports_new_and_legacy_formats() {
        assert_eq!(parse_instance_lock("12345\n67890\n"), (12345, Some(67890)));
        assert_eq!(parse_instance_lock("12345\n"), (12345, None));
        assert_eq!(
            parse_instance_lock(" 12345 \n 67890 \n"),
            (12345, Some(67890))
        );
        assert_eq!(parse_instance_lock("not-a-pid\n"), (0, None));
    }

    #[test]
    fn read_proc_starttime_matches_proc_stat_field_22() {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", std::process::id())) else {
            return; // /proc が無い環境ではスキップ
        };
        // テストバイナリ名に空白や ')' は含まれないため、単純な split でも field 22 が取れる。
        // 独立した取り出し方で starttime のフィールド位置を検証する。
        let expected = stat
            .split_whitespace()
            .nth(21)
            .and_then(|value| value.parse::<u64>().ok());
        assert!(expected.is_some());
        assert_eq!(read_proc_starttime(std::process::id()), expected);
    }
}

/// PINATA_JWT の本番設定エラーを共通判定する単一情報源。
///
/// `production_config_errors` と `pinata_jwt_production_like` が同じ判定を共有する。
/// 未設定・非 UTF-8・空白のみ・開発用 `mock_jwt`（前後空白を含む）を拒否し、
/// 固定文言のみを返す（値やトークンは保持・出力しない）。`allow_mock_auth` には依存しない。
fn pinata_jwt_production_error(value: &common::env::EnvValue) -> Option<&'static str> {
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
fn is_remote_database_url(value: &str) -> bool {
    let is_local = value.starts_with("file:") || !value.contains("://");
    !is_local
}

/// `file:` URL のパス部分が `/` で始まる（絶対パス）かを判定する純粋関数。
fn is_absolute_local_file_url(value: &str) -> bool {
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
fn database_lock_path(path: &str) -> String {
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

/// DNS 解決結果を SSRF 防御ポリシーで検証する純粋関数（fail-closed）。
///
/// 解決結果が空、または 1 つでも許可されない IP（本番は非グローバル IP 全般、
/// mock 時はループバック以外の非グローバル IP）を含む場合は拒否する。
pub(crate) fn validate_resolved_addrs(
    addrs: Vec<std::net::SocketAddr>,
    allow_loopback: bool,
) -> std::io::Result<Vec<std::net::SocketAddr>> {
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "DNS returned no addresses",
        ));
    }
    if addrs
        .iter()
        .any(|addr| !network::is_allowed_outbound_ip(addr.ip(), allow_loopback))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "DNS resolved to a disallowed IP address",
        ));
    }
    Ok(addrs)
}

/// DNS 再バインド（TOCTOU）を防ぐカスタム DNS リゾルバ。
///
/// `reqwest` が接続先ソケットを確立する直前の解決結果のみを検証し、
/// 検証済みの `SocketAddr` 群をそのまま接続層へ渡す。
struct SafeDnsResolver {
    allow_loopback: bool,
}

impl SafeDnsResolver {
    const fn new(allow_loopback: bool) -> Self {
        Self { allow_loopback }
    }
}

impl reqwest::dns::Resolve for SafeDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        let allow_loopback = self.allow_loopback;
        Box::pin(async move {
            let resolved: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let allowed = validate_resolved_addrs(resolved, allow_loopback)?;
            let iter: reqwest::dns::Addrs = Box::new(allowed.into_iter());
            Ok(iter)
        })
    }
}

/// 本番・テスト共通の HTTP クライアントを組み立てる（DNS ポリシー明示版）。
///
/// `Policy::none()` で全リダイレクトを拒否し、`SafeDnsResolver` で DNS 解決結果の
/// 非グローバル IP（DNS 再バインドを含む）を接続前に fail-closed で遮断する。
/// 3xx は追従されず、そのままレスポンスとして呼び出し側へ返る。
pub(crate) fn build_http_client_with_dns_policy(
    timeout: Duration,
    allow_loopback: bool,
) -> reqwest::Result<Client> {
    Client::builder()
        .timeout(timeout)
        .redirect(Policy::none())
        .dns_resolver(Arc::new(SafeDnsResolver::new(allow_loopback)))
        .build()
}

/// テスト共通の HTTP クライアントを組み立てる（ローカルモックサーバ接続を許可）。
#[cfg(test)]
pub(crate) fn build_http_client(timeout: Duration) -> reqwest::Result<Client> {
    build_http_client_with_dns_policy(timeout, true)
}

/// SQLite/libSQL の外部キー制約をコネクション単位で有効化する。
///
/// `PRAGMA foreign_keys` はコネクションごとの設定で、トランザクション中は変更が
/// 無効になる。そのため migration 実行前に呼び出すこと。リモート DB では
/// 接続単位で効かないため、呼び出し側で warn を出す（`run()` を参照）。
pub(crate) async fn enable_foreign_keys(db: &Connection) -> anyhow::Result<()> {
    db.execute("PRAGMA foreign_keys = ON", ())
        .await
        .map_err(|e| anyhow::anyhow!("failed to enable SQLite foreign keys: {e}"))?;
    Ok(())
}

/// 本番の読取プールが保持する接続数。書き込みは単一ライターのまま維持し、
/// 読取だけを複数接続で並行させる（WAL 下では読者が書き込みをブロックしない）。
pub const READ_POOL_SIZE: usize = 4;

/// 全接続共通の busy timeout。WAL 下でもチェックポイント等の一時競合で
/// 即 `SQLITE_BUSY` にせず、短時間の待機で吸収する。
pub const DB_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// ローカル接続へ WAL モードと busy_timeout を明示設定する。
///
/// `PRAGMA journal_mode=WAL` は DB ファイルへ永続化され、`query` で
/// 結果行を受け取る必要がある（`execute` は行を返さない）。
/// in-memory DB は WAL 化できないため `memory` のまま受理する。
/// それ以外で WAL にならなかった場合は起動を止める（fail-closed）。
/// 呼び出し側はトランザクション開始前に呼ぶこと（journal_mode は
/// トランザクション中は変更できない）。
pub(crate) async fn enable_wal_and_busy_timeout(db: &Connection) -> anyhow::Result<()> {
    db.busy_timeout(DB_BUSY_TIMEOUT)?;
    let mode = {
        let mut rows = db.query("PRAGMA journal_mode=WAL", ()).await?;
        match rows.next().await? {
            Some(row) => row.get::<String>(0)?,
            None => String::new(),
        }
    };
    if mode.eq_ignore_ascii_case("wal") || mode.eq_ignore_ascii_case("memory") {
        Ok(())
    } else {
        anyhow::bail!("failed to enable WAL journal mode (got {mode})")
    }
}

/// WAL をメイン DB ファイルへチェックポイント（TRUNCATE）する。
///
/// graceful shutdown の末尾で呼び、停止時点で `-wal` に未適用データが
/// 残らないようにする。バックアップ窓はサーバー停止後に
/// `VACUUM INTO` でスナップショットを取るため、停止時の適用漏れは
/// バックアップ内容には影響しないが、`.db` 本体だけを運ぶ運用や
/// 復元側のサイドカー拒否（`-wal`/`-shm` が残っていれば拒否）と
/// 整合させるために明示的に適用する。読者が残っていて TRUNCATE
/// できない場合は busy をエラーとして返し、呼び出し側は警告に留める。
pub(crate) async fn checkpoint_wal(db: &Connection) -> anyhow::Result<()> {
    let mut rows = db.query("PRAGMA wal_checkpoint(TRUNCATE)", ()).await?;
    match rows.next().await? {
        Some(row) => {
            let busy: i64 = row.get(0)?;
            if busy != 0 {
                anyhow::bail!("wal_checkpoint(TRUNCATE) is busy");
            }
            Ok(())
        }
        None => Ok(()),
    }
}

/// 参照先が存在しない外部キー（孤立行）を検出し、可読な文字列で返す。
///
/// 検出結果の扱い（本番 fail-closed / 開発 warn）は呼び出し側の
/// `foreign_key_startup_error` が決める。ここでは検出と文字列化だけを行う。
pub(crate) async fn find_foreign_key_violations(db: &Connection) -> anyhow::Result<Vec<String>> {
    let mut rows = db
        .query("PRAGMA foreign_key_check", ())
        .await
        .map_err(|e| anyhow::anyhow!("failed to run PRAGMA foreign_key_check: {e}"))?;
    let mut violations = Vec::new();
    while let Some(row) = rows.next().await? {
        let table: String = row.get(0)?;
        let rowid: Option<i64> = row.get(1)?;
        let parent: String = row.get(2)?;
        violations.push(format!("{table}(rowid={rowid:?}) -> {parent}"));
    }
    Ok(violations)
}

/// FK 孤立行検査の結果から、本番起動を拒否する固定文言を導く純粋関数。
///
/// `allow_mock_auth` が真（開発相当）なら常に `None` とし、起動は止めず warn のみとする。
/// 本番相当では、孤立行が1件以上あるか検査自身が失敗した場合に起動拒否文言を返す。
/// 文言に含めるのは件数と `table(rowid=...) -> parent` のみで、環境変数値や秘密値は
/// 一切含めない（`find_foreign_key_violations` が組み立てた文字列だけを利用する）。
pub fn foreign_key_startup_error(
    allow_mock_auth: bool,
    violations: &[String],
    check_failed: bool,
) -> Option<String> {
    if allow_mock_auth {
        return None;
    }
    if !violations.is_empty() {
        return Some(format!(
            "foreign key check found {} orphaned row(s); startup refused: {}",
            violations.len(),
            violations.join("; ")
        ));
    }
    if check_failed {
        return Some(
            "foreign key check could not be completed; startup refused (fail-closed)".to_string(),
        );
    }
    None
}

/// doctor CLI が `production` カテゴリへマージする FK 警告を返す。
///
/// 本番相当（`ALLOW_MOCK_AUTH` 無効）のみ設定済み DB へ `PRAGMA foreign_key_check` を
/// 実行し、上記 `foreign_key_startup_error` と同じ判定で固定文言の警告を返す。
/// リモート DB も対象（`PRAGMA foreign_keys` はコネクション設定だが、
/// `foreign_key_check` は別に動作する）。接続エラーの本文や `DATABASE_TOKEN` は
/// 一切返さず、`check_failed` フラグへ倒す。
pub async fn foreign_key_doctor_warnings() -> Vec<String> {
    let allow_mock_auth = matches!(
        common::env::bool_env_state(common::env::read_env("ALLOW_MOCK_AUTH")),
        common::env::BoolEnvState::Valid(true)
    );
    if allow_mock_auth {
        // 開発相当では起動時も warn のみなので doctor の production カテゴリへは加えない。
        return Vec::new();
    }
    let checked = match open_db_for_foreign_key_check().await {
        Ok(db) => find_foreign_key_violations(&db).await,
        Err(e) => Err(e),
    };
    let (violations, check_failed) = match checked {
        Ok(violations) => (violations, false),
        // エラー本文には設定値が混じり得るため保持せず、失敗フラグだけを渡す。
        Err(_) => (Vec::new(), true),
    };
    foreign_key_startup_error(allow_mock_auth, &violations, check_failed)
        .into_iter()
        .collect()
}

/// `DATABASE_TOKEN` が非 UTF-8 の場合の固定文言。値・生バイトはエコーしない。
/// `sign_audit_export::database_token_from_env_value` と同じ契約。
const DATABASE_TOKEN_INVALID: &str = "DATABASE_TOKEN must be a valid UTF-8 string";

/// `read_env` の結果から DB トークンを取り出す純粋版。
/// 未設定は空文字、非 UTF-8 は固定文言で拒否し、生バイトを保持しない。
pub fn database_token_from_env_value(value: common::env::EnvValue) -> anyhow::Result<String> {
    match value {
        common::env::EnvValue::Utf8(token) => Ok(token),
        common::env::EnvValue::Missing => Ok(String::new()),
        common::env::EnvValue::NonUtf8 => anyhow::bail!("{DATABASE_TOKEN_INVALID}"),
    }
}

/// `EnvValue` を「利用する UTF-8 値」と「非 UTF-8 の固定文言警告」へ分類する共通関数。
///
/// `run()` は `common::env::read_env`、`doctor` は `common::env::classify(lookup(..))`
/// で得た同じ `EnvValue` を渡し、未設定 / 非 UTF-8 / 有効値の扱いを共有する。
/// 警告にはキー名と理由だけを含め、値・生バイトは一切含めない。
pub fn env_value_for_use<'a>(
    name: &str,
    value: &'a common::env::EnvValue,
) -> (Option<&'a str>, Option<String>) {
    match value {
        common::env::EnvValue::Utf8(value) => (Some(value.as_str()), None),
        common::env::EnvValue::Missing => (None, None),
        common::env::EnvValue::NonUtf8 => (
            None,
            Some(format!(
                "{name} is not valid UTF-8; ignoring the value (value redacted)"
            )),
        ),
    }
}

/// doctor の FK 検査用に `run()` と同じ DSN 解決で DB を開く（接続先はエコーしない）。
async fn open_db_for_foreign_key_check() -> anyhow::Result<Connection> {
    let db_url = match common::env::read_env("DATABASE_URL") {
        common::env::EnvValue::Utf8(value) => value.trim().to_string(),
        // 未設定・非 UTF-8 は `file:local.db` へ黙ってフォールバックしない。
        // 検査失敗として Err を返し、呼び出し側の (Vec::new(), true) → fail-closed
        // 警告経路へ倒す（固定文言のみで設定値はエコーしない）。
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => {
            anyhow::bail!("DATABASE_URL is not configured for foreign key check")
        }
    };
    // 非 UTF-8 は「未設定」とせず固定文言のエラーへ倒す。呼び出し側の
    // foreign_key_doctor_warnings が値を保持せず fail-closed 警告へ変換する。
    let db_token = database_token_from_env_value(common::env::read_env("DATABASE_TOKEN"))?;
    if !is_remote_database_url(&db_url) {
        let path = db_url.strip_prefix("file:").unwrap_or(&db_url);
        let db = Builder::new_local(path).build().await?;
        Ok(db.connect()?)
    } else {
        let db = Builder::new_remote(db_url, db_token).build().await?;
        Ok(db.connect()?)
    }
}

/// 起動時に読む真偽値フラグの受理値を検証する。
/// 未設定は `false`、不正値（受理値外・非 UTF-8）は固定文言で起動拒否（fail-closed）する。
/// per-request で読むフラグもここで検証し、読込側は `Valid(true)` のみ真とする二段構えにする。
fn bool_env_at_startup(name: &str) -> anyhow::Result<bool> {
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

pub async fn run() -> anyhow::Result<()> {
    init_tracing();

    // BIND_ADDR / PORT は read_env で一度だけ読み、IpAddr / u16 へ fail-closed に
    // パースする。未設定は現行の `[::]:3000`、不正値・特権ポート・範囲外は
    // 固定文言で起動拒否（値はエコーしない）。DB 接触より前に確定させる。
    let bind_addr = resolve_bind_addr(
        common::env::read_env("BIND_ADDR"),
        common::env::read_env("PORT"),
    )
    .map_err(anyhow::Error::msg)?;

    let allow_mock_auth = bool_env_at_startup("ALLOW_MOCK_AUTH")?;
    // EXPOSE_INTERNAL_ERRORS は起動時に一度だけ解釈し、以降は AppState の注入値だけを
    // 参照する（per-request の環境変数読みは廃止）。不正値は fail-closed で起動拒否する。
    let expose_internal_errors = bool_env_at_startup("EXPOSE_INTERNAL_ERRORS")?;
    // OIDC 未構成時も OidcState::from_env_with は cookie_secure を見ないため、
    // ここでも受理値を検証して不正値を起動拒否する（fail-closed）。
    bool_env_at_startup("OIDC_COOKIE_SECURE")?;
    // JWT_REQUIRE_KID も共通 parse_bool_env で検証し、不正値は起動拒否する。
    let require_kid = bool_env_at_startup("JWT_REQUIRE_KID")?;
    // ALLOW_IPV4_LOCALHOST は per-request 読込のため起動拒否ではなく警告に留める。
    // network::ipv4_permitted で Valid(true) 以外→false（fail-closed）とする二段構えの理由を参照。
    // 非 UTF-8 も Invalid として同じ固定文言で警告し、生バイトはエコーしない。
    if !matches!(
        common::env::bool_env_state(common::env::read_env("ALLOW_IPV4_LOCALHOST")),
        common::env::BoolEnvState::Unset | common::env::BoolEnvState::Valid(_)
    ) {
        warn!(
            "ALLOW_IPV4_LOCALHOST must be one of 1/true/0/false; \
             ignoring invalid value (fail-closed)"
        );
    }
    // `from_env()` は不正な OIDC 設定で panic するため、同じ環境変数読み取りを行う
    // `from_env_with()` を直接呼び、Err を anyhow エラーとして起動失敗を伝播させる。
    // 本番必須設定の判定は共通バリデータの `required_present` を渡す（doctor と同じ）。
    let oidc_validation = validate_oidc_config_with(|name: &str| std::env::var(name));
    let oidc = oidc::OidcState::from_env_with(|name: &str| std::env::var(name))
        .map_err(|message| anyhow::anyhow!("invalid OIDC configuration: {message}"))?;
    // PINATA_JWT は共通分類器の EnvValue をそのまま production_config_errors へ渡す。
    // 非 UTF-8 は「未設定」として飲まず、同じ固定文言の起動拒否へつなぐ（値はエコーしない）。
    let pinata_jwt_env = common::env::read_env("PINATA_JWT");
    // 起動時に一度だけ解決して AppState へ保持する（per-request の read_env は廃止）。
    // doctor と同じ production_config_errors 判定で、実トークンのみ Some となる。
    let pinata_jwt = resolve_pinata_jwt(pinata_jwt_env.clone());
    // AUDIT_EXPECT_ROOT は PINATA_JWT と同じ設定フェーズで一度だけ読み、
    // 未設定 / 非 UTF-8 を「未設定」と混同しない。hex 検証は共有ヘルパへ委譲する。
    let audit_expect_root_env = common::env::read_env("AUDIT_EXPECT_ROOT");
    // DATABASE_URL は read_env で一度だけ読み、未設定 / 非 UTF-8 を「未設定」と混同しない。
    // 本番相当では production_database_url_error が固定文言で起動拒否し、開発（mock 有効）では
    // 従来どおり file:local.db へフォールバックする（値はエコーしない）。
    let database_url_env = common::env::read_env("DATABASE_URL");
    // DB 接続先と symlink 判定・ロック導出で同じ値を使う（前後空白を trim）。
    // 本番相当は上の検査で絶対 file: パスが必須であり、開発のみ暗黙既定へフォールバックする。
    let db_url = match &database_url_env {
        common::env::EnvValue::Utf8(value) => value.trim().to_string(),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => {
            "file:local.db".to_string()
        }
    };
    let local_path = if !is_remote_database_url(&db_url) {
        Some(db_url.strip_prefix("file:").unwrap_or(&db_url).to_string())
    } else {
        None
    };
    let mut config_errors = production_config_errors(
        allow_mock_auth,
        oidc_validation.required_present,
        pinata_jwt_env,
    );
    config_errors.extend(production_database_url_error(
        allow_mock_auth,
        database_url_env.clone(),
    ));
    // ADR-0013 P2: 本番相当では DB の file: パスが symlink なら起動拒否する。
    // DB 生成・lock 取得より前の設定フェーズで確定させ、部分適用を残さない（値は非エコー）。
    if let Some(path) = &local_path
        && let Some(message) = production_database_symlink_error(allow_mock_auth, path)
    {
        config_errors.push(message);
    }
    // AUDIT_EXPECT_ROOT も DB 接続・マイグレーション・instance.lock・FK 検査より前に
    // 起動拒否を確定させる（doctor の audit_expect_root と同じ共有判定）。
    config_errors.extend(production_audit_expect_root_error(
        allow_mock_auth,
        audit_expect_root_env,
    ));
    // ALLOWED_ORIGINS も同じ設定フェーズで検証する。本番相当では未設定・非 UTF-8・
    // 空・全不正を fail-closed で起動拒否し、doctor の allowed_origins と共有判定する。
    let allowed_origins_env = common::env::read_env("ALLOWED_ORIGINS");
    config_errors.extend(production_allowed_origins_error(
        allow_mock_auth,
        allowed_origins_env.clone(),
    ));
    // 決済 HD 派生は xpub のみを受け付ける。旧 PAYMENT_RECEIVING_XPRV の設定や
    // PAYMENT_RECEIVING_XPUB への xprv 注入は、mock の有無にかかわらず起動拒否する
    // （API サーバプロセスが秘密拡張鍵を保持しないための fail-closed）。
    // 同じ EnvValue を後段の解決でも再利用し、環境変数の再読はしない。
    let payment_xpub_env = common::env::read_env("PAYMENT_RECEIVING_XPUB");
    let payment_xprv_env = common::env::read_env("PAYMENT_RECEIVING_XPRV");
    if let Some(message) =
        payments::receiving_xpub_startup_error(&payment_xpub_env, &payment_xprv_env)
    {
        config_errors.push(message);
    }
    // ALLOW_MOCK_AUTH=1 と本番相当設定の併用は doctor の
    // mock_auth_with_production_config と同じ共有ヘルパで起動拒否する。
    // モック経由で任意 user_hash の JWT が発行される状態をここで防ぐ（値は非エコー）。
    if let Some(message) =
        mock_auth_with_production_config_error(allow_mock_auth, |name: &str| std::env::var(name))
    {
        config_errors.push(message);
    }
    if !config_errors.is_empty() {
        return Err(anyhow::anyhow!(
            "Production configuration is incomplete: {}",
            config_errors.join("; ")
        ));
    }

    // R2-SERVER: JWT 鍵（HS256 秘密長 / RSA PEM / 検証鍵 / JWT_REQUIRE_KID 整合）と
    // AGE ポリシーは DB 接続・マイグレーション・instance.lock・FK 検査より前の
    // この設定フェーズで確定させる。設定エラーで起動失敗しても部分適用 DB/ロックが
    // 残らないことを保証する（ロック取得後のエラー経路は下流の guard で保険をかける）。
    let rsa_pem_env = common::env::read_env("JWT_RSA_PRIVATE_KEY_PEM");
    let jwt_secret_env = common::env::read_env("JWT_SECRET");
    let verification_keys_env = common::env::read_env("JWT_RSA_VERIFICATION_KEYS");
    // JWT の非 UTF-8 を「未設定」と混同すると RS256 → HS256 へ黙って倒れるため起動拒否する。
    // 分類は doctor と同じ env_value_for_use を使い、固定文言のみを返す。
    for (name, value) in [
        ("JWT_RSA_PRIVATE_KEY_PEM", &rsa_pem_env),
        ("JWT_SECRET", &jwt_secret_env),
        ("JWT_RSA_VERIFICATION_KEYS", &verification_keys_env),
    ] {
        if let Some(warning) = env_value_for_use(name, value).1 {
            return Err(anyhow::anyhow!("{warning}; refusing to start"));
        }
    }
    let (rsa_pem, _) = env_value_for_use("JWT_RSA_PRIVATE_KEY_PEM", &rsa_pem_env);
    let (jwt_secret, _) = env_value_for_use("JWT_SECRET", &jwt_secret_env);
    let (verification_keys, _) =
        env_value_for_use("JWT_RSA_VERIFICATION_KEYS", &verification_keys_env);
    let jwt_keys = jwt_keys_from_env(
        rsa_pem.map(ToString::to_string),
        jwt_secret.map(ToString::to_string),
        verification_keys,
        require_kid,
    )
    .map_err(|e| anyhow::anyhow!(e))?;
    tracing::info!("JWT signing algorithm: {}", jwt_keys.algorithm_name());

    let age_policy = common::age::AgePolicy::from_env()
        .map_err(|e| anyhow::anyhow!("Invalid age policy configuration: {e}"))?;
    tracing::info!(
        "Age policy: default_minimum_age={}, country_overrides={}, configuration_satisfied={}, require_explicit_configuration={}, enforcement_mode={}, settings_always_public={}",
        age_policy.default_minimum_age,
        age_policy.country_minimums.len(),
        age_policy.configuration_satisfied(),
        age_policy.require_explicit_configuration,
        age_policy.enforcement_mode,
        age_policy.settings_always_public
    );

    // db_url / local_path は設定フェーズで一度だけ解決済み（検証と接続で同じ値を使う）。
    // DATABASE_TOKEN も共通分類器で一度だけ読む。非 UTF-8 は「未設定」として
    // 空トークンへ倒さず、固定文言で起動拒否する（値・生バイトはエコーしない）。
    // sign_audit_export の database_token_from_env_value と同じ契約。
    let db_token = database_token_from_env_value(common::env::read_env("DATABASE_TOKEN"))?;

    // 書き込み用接続と読取プールを分離する。同一 Database から複数接続を
    // 開き、ローカル DB には WAL + busy_timeout を全接続へ明示設定する
    // （journal_mode はファイル永続 + busy_timeout は接続単位のため両方必要）。
    // in-memory DB は接続ごとに別 DB になるため、書き込み接続を共用する
    // 単一接続プールへ倒し、読取側は write_lock で直列化する。
    let (db, read_pool) = if let Some(path) = &local_path {
        let database = Builder::new_local(path).build().await?;
        let connection = database.connect()?;
        enable_wal_and_busy_timeout(&connection).await?;
        // SQLite/libSQL の FK 制約はコネクション単位。migration より前に有効化する。
        // これにより 012_favorites の ON DELETE CASCADE などが本番でも効く。
        enable_foreign_keys(&connection).await?;
        let read_pool = if path == ":memory:" {
            ReadDbPool::single_shared(Arc::new(connection.clone()))
        } else {
            let mut read_connections = Vec::with_capacity(READ_POOL_SIZE);
            for _ in 0..READ_POOL_SIZE {
                let read_connection = database.connect()?;
                enable_wal_and_busy_timeout(&read_connection).await?;
                enable_foreign_keys(&read_connection).await?;
                read_connections.push(Arc::new(read_connection));
            }
            ReadDbPool::separate(read_connections)
        };
        (connection, read_pool)
    } else {
        // リモート DB では PRAGMA がコネクション単位で効かないため、書き込み側で
        // 参照整合性を担保する必要がある（単一ライター警告とは別に明示する）。
        warn!(
            "remote DB configured: `PRAGMA foreign_keys = ON` is per-connection and not enforced; ensure referential integrity at the writer"
        );
        let database = Builder::new_remote(db_url, db_token).build().await?;
        let connection = database.connect()?;
        let mut read_connections = Vec::with_capacity(READ_POOL_SIZE);
        for _ in 0..READ_POOL_SIZE {
            read_connections.push(Arc::new(database.connect()?));
        }
        (connection, ReadDbPool::separate(read_connections))
    };
    // 停止時チェックポイントの対象はローカルファイル DB のみ（in-memory / リモートは対象外）。
    let db_is_local_file = local_path.as_deref().is_some_and(|path| path != ":memory:");

    // 単一ライター運用を起動時に強制する。ロックファイルを原子的に作成し、
    // 第二インスタンスの起動を fail-closed で拒否する。
    // リモート DB はこの排他が使えないため警告に留める。
    let instance_lock = if let Some(path) = &local_path {
        // canonicalize 後の実パスからロック名を導出し、別 symlink 経由の起動でも
        // 同一 DB なら同じロックを共有する（本番では symlink 自体を既に拒否済み）。
        let lock_path = database_lock_path(path);
        acquire_instance_lock(&lock_path)?;
        tracing::info!("single-writer lock acquired: {lock_path}");
        Some(lock_path)
    } else {
        warn!("remote DB configured: single-writer lock is not enforced; ensure only one writer");
        None
    };
    // R2-SERVER: ここからの早期 return（migration / FK 検査 / リスナ bind 等）でも
    // instance.lock を残さないためのガード。成功経路の明示削除は末尾で維持する。
    let mut instance_lock_guard = instance_lock
        .as_ref()
        .map(|path| InstanceLockGuard::new(path.clone()));

    // Run database migrations
    migration::run_migrations(&db).await?;
    // Detect checksum drift in already-applied migrations
    migration::verify_migrations(&db).await?;

    // FK 有効化後に孤立行が残っていないか検査する。本番相当（mock 無効）では孤立行の
    // 検出・検査失敗を fail-closed で起動拒否とし、是正 CLI は設けない（ADR-0010）。
    // 開発（mock 有効）では起動を止めず warn のみとする。`PRAGMA foreign_key_check` は
    // `PRAGMA foreign_keys`（コネクション設定）とは別に動作するためリモート DB も対象。
    match find_foreign_key_violations(&db).await {
        Ok(violations) if !violations.is_empty() => {
            if let Some(message) = foreign_key_startup_error(allow_mock_auth, &violations, false) {
                return Err(anyhow::anyhow!(message));
            }
            warn!(
                "foreign key check found {} orphaned row(s): {}",
                violations.len(),
                violations.join("; ")
            );
        }
        Ok(_) => {}
        Err(e) => {
            if let Some(message) = foreign_key_startup_error(allow_mock_auth, &[], true) {
                return Err(anyhow::anyhow!(message));
            }
            warn!("foreign key check could not be completed: {e}");
        }
    }

    // IPFS / 決済の環境変数は read_env で一度だけ読み、
    // 「未設定」「非 UTF-8」「有効な UTF-8」を区別する（値・生バイトはエコーしない）。
    // JWT 鍵と AGE ポリシーは DB 接触前の設定フェーズへ移動済み。
    let ipfs_gateways_env = common::env::read_env("IPFS_GATEWAYS");
    let ipfs_timeout_env = common::env::read_env("IPFS_TIMEOUT_SECS");
    let ipfs_attempts_env = common::env::read_env("IPFS_MAX_ATTEMPTS");
    let payment_address_env = common::env::read_env("PAYMENT_RECEIVING_ADDRESS");
    // PAYMENT_RECEIVING_XPUB / 旧 PAYMENT_RECEIVING_XPRV は設定フェーズ（DB 接触前）で
    // 読み済みのため、ここでは再読しない。

    // IPFS の非 UTF-8 は固定文言の警告のうえ未設定として扱う（fail-closed）。
    let (gateways_value, warning) = env_value_for_use("IPFS_GATEWAYS", &ipfs_gateways_env);
    if let Some(warning) = warning {
        warn!("{warning}");
    }
    let ipfs_gateways = ipfs_gateways(gateways_value);
    if ipfs_gateways.is_empty() {
        warn!("IPFS_GATEWAYS is empty; content retrieval will fail");
    } else {
        tracing::info!(
            "IPFS_GATEWAYS: {} gateway(s) configured",
            ipfs_gateways.len()
        );
    }
    let (timeout_value, timeout_warning) = numeric_env_value_in_range(
        "IPFS_TIMEOUT_SECS",
        &ipfs_timeout_env,
        IPFS_TIMEOUT_BOUNDS.0,
        IPFS_TIMEOUT_BOUNDS.1,
    );
    if let Some(warning) = timeout_warning {
        warn!("{warning}");
    }
    let ipfs_timeout = ipfs_timeout(timeout_value);
    let (attempts_value, attempts_warning) = numeric_env_value_in_range(
        "IPFS_MAX_ATTEMPTS",
        &ipfs_attempts_env,
        IPFS_MAX_ATTEMPTS_BOUNDS.0,
        IPFS_MAX_ATTEMPTS_BOUNDS.1,
    );
    if let Some(warning) = attempts_warning {
        warn!("{warning}");
    }
    let ipfs_max_attempts = ipfs_max_attempts(attempts_value);

    // 決済の非 UTF-8 も固定文言の警告へ倒し、未設定と同じく機能を無効化する。
    let (payment_address, warning) =
        env_value_for_use("PAYMENT_RECEIVING_ADDRESS", &payment_address_env);
    if let Some(warning) = warning {
        warn!("{warning}");
    }
    let payment_receiving_address = payment_address
        .filter(|address| {
            if payments::is_valid_eth_address(address) {
                true
            } else {
                warn!("PAYMENT_RECEIVING_ADDRESS is not a valid 0x address; payment orders are disabled");
                false
            }
        })
        .map(ToString::to_string);

    if oidc.is_none() {
        tracing::info!("OIDC is not configured; JPKI OIDC endpoints are disabled");
    }

    // xpub の検証は設定フェーズの receiving_xpub_startup_error で確定済みであり、
    // ここでの再検証は AppState へ秘密鍵を含めないための二段目の防御である。
    let (payment_xpub, warning) = env_value_for_use("PAYMENT_RECEIVING_XPUB", &payment_xpub_env);
    if let Some(warning) = warning {
        warn!("{warning}");
    }
    let payment_receiving_xpub = payment_xpub
        .map(str::trim)
        .filter(|xpub| !xpub.is_empty())
        .filter(|xpub| {
            if payments::derive_receiving_address(xpub, 0).is_ok() {
                true
            } else {
                warn!("PAYMENT_RECEIVING_XPUB is invalid; HD derivation is disabled");
                false
            }
        })
        .map(ToString::to_string);

    // TRUSTED_PROXY_CIDRS を起動時に評価する（不正な要素は警告され無視される）。
    // ログも範囲解決と同じ read_env ベースの分類結果を使い、非 UTF-8 は
    // 「設定済み」として扱わず空範囲（fail-closed）であることを示す。
    let trusted_proxy_cidrs_state = network::trusted_proxy_cidrs_state();
    let trusted_proxy_ranges = network::trusted_proxy_ranges();
    match trusted_proxy_cidrs_state {
        common::env::EnvValue::Utf8(_) => tracing::info!(
            "TRUSTED_PROXY_CIDRS: {} valid range(s) enabled",
            trusted_proxy_ranges.len()
        ),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => {
            tracing::info!("TRUSTED_PROXY_CIDRS: not configured");
        }
    }

    // AGE ポリシーは前述の DB 接触前フェーズで解決済み（age_policy はそこで束縛）。

    // R2-REMOTE-REVOKE: 起動時ロードのメモリは positive-only 失効キャッシュとして残す。
    // 失効済みの sub 閾値 / sid のみを保持し、認証時の判定は DB を正本として行う。
    // miss 時に必ず DB を照会し、否定結果はキャッシュしない（他インスタンスの
    // 失効を取りこぼさないため）。周期/起動 purge が同じカットオフで DB 行を削除した
    // ときは、削除 sid をこの positive-only キャッシュからも反映的に削除する。
    // 永続化済みの sub 失効閾値を起動時にロードする。
    let revoked_subs_before = {
        let mut rows = db
            .query("SELECT sub, revoked_at FROM revoked_subs", ())
            .await?;
        let mut map = HashMap::new();
        while let Some(row) = rows.next().await? {
            let sub: String = row.get(0)?;
            let revoked_at: i64 = row.get(1)?;
            map.insert(sub, revoked_at as usize);
        }
        Arc::new(Mutex::new(map))
    };

    // 永続化済みの失効 sid を起動時にロードする（再起動でログアウトが無効化されない）。
    let revoked_sessions = {
        let mut rows = db.query("SELECT sid FROM revoked_sessions", ()).await?;
        let mut set = HashSet::new();
        while let Some(row) = rows.next().await? {
            let sid: String = row.get(0)?;
            set.insert(sid);
        }
        Arc::new(Mutex::new(set))
    };

    // MODERATION_OPERATOR_HASHES は common::env::read_env で分類する（値・生バイトは保持しない）。
    // 非 UTF-8 は固定文言警告のうえ未設定扱い（fail-closed）とし、BAN/UNBAN/UNPIN が
    // 全拒否になる設定ミスを明示する。doctor の production 診断と同じ文言を共有する。
    let moderation_operators_env = common::env::read_env("MODERATION_OPERATOR_HASHES");
    let moderation_operators_value = match &moderation_operators_env {
        common::env::EnvValue::Utf8(value) => Some(value.as_str()),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
    };
    if matches!(&moderation_operators_env, common::env::EnvValue::NonUtf8) {
        warn!("{MODERATION_OPERATORS_NON_UTF8_WARNING}");
    }
    let moderation_operators = Arc::new(moderation_operators(moderation_operators_value));
    if moderation_operators.is_empty() {
        warn!("MODERATION_OPERATOR_HASHES is not set: BAN/unban/unpin endpoints are disabled");
    }

    // 本番相当（モック認証無効）のみ IP 単位のレート制限と同時実行上限を有効化する。
    let rate_limit = if allow_mock_auth {
        None
    } else {
        use std::num::NonZeroU32;
        let rate_limit_env = common::env::read_env("RATE_LIMIT_PER_MIN");
        let (rate_limit_input, rate_limit_warning) = numeric_env_value_in_range(
            "RATE_LIMIT_PER_MIN",
            &rate_limit_env,
            RATE_LIMIT_PER_MIN_BOUNDS.0,
            RATE_LIMIT_PER_MIN_BOUNDS.1,
        );
        if let Some(warning) = rate_limit_warning {
            warn!("{warning}");
        }
        let concurrency_env = common::env::read_env("MAX_CONCURRENT_REQUESTS");
        let (concurrency_input, concurrency_warning) = numeric_env_value_in_range(
            "MAX_CONCURRENT_REQUESTS",
            &concurrency_env,
            MAX_CONCURRENT_REQUESTS_BOUNDS.0,
            MAX_CONCURRENT_REQUESTS_BOUNDS.1,
        );
        if let Some(warning) = concurrency_warning {
            warn!("{warning}");
        }
        let external_concurrency_env = common::env::read_env("MAX_CONCURRENT_EXTERNAL_REQUESTS");
        let (external_concurrency_input, external_concurrency_warning) = numeric_env_value_in_range(
            "MAX_CONCURRENT_EXTERNAL_REQUESTS",
            &external_concurrency_env,
            MAX_CONCURRENT_REQUESTS_BOUNDS.0,
            MAX_CONCURRENT_REQUESTS_BOUNDS.1,
        );
        if let Some(warning) = external_concurrency_warning {
            warn!("{warning}");
        }
        let per_min = rate_limit_per_min(rate_limit_input);
        let quota = governor::Quota::per_minute(
            NonZeroU32::new(per_min)
                .unwrap_or_else(|| unreachable!("rate_limit_per_min returns a positive value")),
        );
        Some(Arc::new(RateLimitState::new(
            governor::RateLimiter::keyed(quota),
            max_concurrent_requests(concurrency_input),
            max_concurrent_requests(external_concurrency_input),
        )))
    };

    let oidc_timeout_env = common::env::read_env("OIDC_HTTP_TIMEOUT_SECS");
    let (oidc_timeout_input, oidc_timeout_warning) = numeric_env_value_in_range(
        "OIDC_HTTP_TIMEOUT_SECS",
        &oidc_timeout_env,
        OIDC_HTTP_TIMEOUT_BOUNDS.0,
        OIDC_HTTP_TIMEOUT_BOUNDS.1,
    );
    if let Some(warning) = oidc_timeout_warning {
        warn!("{warning}");
    }
    let shared_state = Arc::new(AppState {
        db: Arc::new(db),
        read_db: read_pool,
        http_client: build_http_client_with_dns_policy(
            oidc_http_timeout(oidc_timeout_input),
            allow_mock_auth,
        )
        .map_err(|e| anyhow::anyhow!("Failed to build HTTP client: {e}"))?,
        jwt_keys: Arc::new(jwt_keys),
        allow_mock_auth,
        expose_internal_errors,
        // 起動時に解決済みの PINATA_JWT（実トークンのみ Some、値はログへ出さない）。
        pinata_jwt,
        ipfs_gateways,
        ipfs_timeout,
        ipfs_max_attempts,
        payment_receiving_address,
        payment_receiving_xpub,
        payment_verifier: None,
        oidc,
        revoked_sessions,
        revoked_subs_before,
        age_policy,
        moderation_operators,
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        rate_limit,
        // 起動時の read_env 結果を唯一の情報源として解決済みの許可リストを保持する
        // （build_router は環境変数を再読せず、この値のみを使う）。
        allowed_origins: allowed_origins(
            match &allowed_origins_env {
                common::env::EnvValue::Utf8(value) => Some(value.as_str()),
                common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
            },
            allow_mock_auth,
        ),
    });

    let worker_db = Arc::clone(&shared_state.db);
    // 停止時 WAL チェックポイント用。shared_state は build_router へ move されるため先に複製する。
    let checkpoint_db = Arc::clone(&shared_state.db);
    let worker_oidc = shared_state.oidc.clone();
    let worker_metrics = Arc::clone(&shared_state.metrics);
    // 周期 purge が revoked_sessions の positive-only キャッシュも回収できるよう渡す。
    let worker_revoked_sessions = Arc::clone(&shared_state.revoked_sessions);
    // 周期 finalizer がレート制限キーを回収できるよう共有状態を渡す。
    let worker_rate_limit = shared_state.rate_limit.clone();
    // finalizer の JoinHandle 結果を検査する際に使う Metrics（shared_state は build_router へ move される）。
    let shutdown_metrics = Arc::clone(&shared_state.metrics);
    let shutdown_flag = Arc::clone(&shared_state.shutting_down);
    let app = build_router(shared_state);

    let finalize_interval_env = common::env::read_env("MODERATION_FINALIZE_INTERVAL_SECS");
    let (finalize_interval_input, finalize_interval_warning) = numeric_env_value_in_range(
        "MODERATION_FINALIZE_INTERVAL_SECS",
        &finalize_interval_env,
        MODERATION_FINALIZE_INTERVAL_BOUNDS.0,
        MODERATION_FINALIZE_INTERVAL_BOUNDS.1,
    );
    if let Some(warning) = finalize_interval_warning {
        warn!("{warning}");
    }
    let finalize_interval = moderation_finalize_interval(finalize_interval_input);
    // ADR-0013 P4: REQUEST_TIMEOUT_SECS も起動時に一度だけ検証し、不正値は固定警告のうえ
    // 既定 30 秒へフォールバックする（doctor 側の production 診断は親が接続する）。
    let request_timeout_env = common::env::read_env("REQUEST_TIMEOUT_SECS");
    let (_, request_timeout_warning) = numeric_env_value_in_range(
        "REQUEST_TIMEOUT_SECS",
        &request_timeout_env,
        REQUEST_TIMEOUT_SECS_BOUNDS.0,
        REQUEST_TIMEOUT_SECS_BOUNDS.1,
    );
    if let Some(warning) = request_timeout_warning {
        warn!("{warning}");
    }
    // ポート占有等の bind 失敗時に finalizer をデタッチしないよう、bind を先に行う。
    // BIND_ADDR / PORT は起動時に fail-closed で解決済み（未設定は `[::]:3000`）。
    let addr = bind_addr;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("openIllustration Backend listening on {}", addr);

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    // レート制限キーの sweep は finalize 周期に依存させない独立タスクで回す
    // （finalize が最大 3600 秒へ延びてもキー回収は RATE_LIMIT_SWEEP_INTERVAL）。
    let rate_limit_sweeper = tokio::spawn(run_rate_limit_sweeper(
        worker_rate_limit.clone(),
        Arc::clone(&shutdown_metrics),
        shutdown_rx.clone(),
        RATE_LIMIT_SWEEP_INTERVAL,
    ));
    let finalizer = tokio::spawn(run_moderation_finalizer_with_cleanup(
        worker_db,
        worker_oidc,
        finalize_interval,
        shutdown_rx,
        worker_metrics,
        FinalizerCleanupContext {
            rate_limit: worker_rate_limit,
            revoked_sessions: Some(worker_revoked_sessions),
        },
    ));

    let drain_timeout_env = common::env::read_env("GRACEFUL_DRAIN_TIMEOUT_SECS");
    let (drain_timeout_input, drain_timeout_warning) = numeric_env_value_in_range(
        "GRACEFUL_DRAIN_TIMEOUT_SECS",
        &drain_timeout_env,
        GRACEFUL_DRAIN_TIMEOUT_BOUNDS.0,
        GRACEFUL_DRAIN_TIMEOUT_BOUNDS.1,
    );
    if let Some(warning) = drain_timeout_warning {
        warn!("{warning}");
    }
    let drain_timeout = graceful_drain_timeout(drain_timeout_input);
    // ドレイン上限は「shutdown シグナルを受けた後」にだけ適用する。
    // server future 全体を timeout で包むと、シグナルが無い通常運用でも
    // drain_timeout（既定30秒）でプロセスが終了してしまう。
    let drain_watch = shutdown_tx.subscribe();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        // 先に readiness を 503 へ切り替え、LB がヘルスチェックでこのインスタンスを
        // 除外できる窓を作ってから drain を開始する（新規リクエストの到着を減らす）。
        shutdown_flag.store(true, std::sync::atomic::Ordering::Release);
        let _ = shutdown_tx.send(());
        tokio::time::sleep(READINESS_DRAIN_WINDOW).await;
    });

    // シグナル前は無期限で待ち、シグナル receipt 後だけ drain_timeout を適用する。
    let mut server = Box::pin(server.into_future());
    await_server_with_drain_timeout(server.as_mut(), drain_watch, drain_timeout)
        .await
        .map_err(AppError::Internal)?;
    match finalizer.await {
        Ok(()) => {}
        Err(error) => {
            tracing::error!("Moderation finalizer task failed: {}", error);
            shutdown_metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    match rate_limit_sweeper.await {
        Ok(()) => {}
        Err(error) => {
            tracing::error!("Rate limit sweeper task failed: {}", error);
        }
    }
    // サーバー・周期タスク停止後に WAL をメイン DB へ適用する。
    // バックアップ窓は停止後に VACUUM INTO を取るため失敗しても起動失敗にはせず、
    // instance.lock 削除（バックアップ/復元側のサイドカー拒否の前提）より前に警告として残す。
    if db_is_local_file {
        match checkpoint_wal(&checkpoint_db).await {
            Ok(()) => tracing::info!("WAL checkpoint completed before shutdown"),
            Err(error) => tracing::warn!("WAL checkpoint failed during shutdown: {error}"),
        }
    }
    // ロックファイルを削除して次の起動を許可する。
    if let Some(path) = instance_lock {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            // 既に削除済み（別プロセスが回収した等）は正常系として扱う。
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(
                    "Failed to remove instance lock file {}: kind={:?}, error={}",
                    path,
                    error.kind(),
                    error
                );
            }
        }
    }
    // 成功経路の明示削除が済んだのでエラー経路ガードを解除する（二重削除しない）。
    if let Some(guard) = &mut instance_lock_guard {
        guard.disarm();
    }
    Ok(())
}

/// 停止シグナル受領後、readiness を先に 503 へ切り替えてから graceful shutdown を
/// 開始するためのドレイン窓。LB のヘルスチェック間隔を考慮した固定値（値はログへ出さない）。
const READINESS_DRAIN_WINDOW: Duration = Duration::from_secs(5);

/// サーバー future を「シグナル受信前は無期限、受信後は drain_timeout のみ」で待つ。
///
/// `timeout(drain_timeout, server)` とするとシグナルが無い通常運用でも
/// drain_timeout 経過でプロセスが終了するため、watch の changed() を境に分岐する。
async fn await_server_with_drain_timeout(
    mut server: std::pin::Pin<&mut dyn std::future::Future<Output = Result<(), std::io::Error>>>,
    mut drain_watch: tokio::sync::watch::Receiver<()>,
    drain_timeout: std::time::Duration,
) -> Result<(), String> {
    tokio::select! {
        result = &mut server => result.map_err(|e| e.to_string()),
        changed = drain_watch.changed() => {
            if changed.is_err() {
                return Err("shutdown watch channel closed".to_string());
            }
            match tokio::time::timeout(drain_timeout, server.as_mut()).await {
                Ok(result) => result.map_err(|e| e.to_string()),
                Err(_) => Err("drain timed out".to_string()),
            }
        }
    }
}

/// SIGINT / SIGTERM を待つ。受信後は `axum::serve` が処理中リクエストの完了を待って停止する。
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            // Ctrl-C を購読できない場合は SIGTERM のみで停止する（SIGTERM 側と対称）。
            tracing::warn!("Failed to register Ctrl-C signal handler; waiting for SIGTERM only");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        } else {
            // SIGTERM を購読できない場合は ctrl-c のみで停止する。
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Shutdown signal received; draining in-flight requests");
}

#[derive(Serialize, Deserialize)]
pub struct AuditLogResponse {
    pub log_id: i64,
    pub cid: String,
    pub old_status: Option<String>,
    pub new_status: String,
    pub changed_by: String,
    pub reason: Option<String>,
    pub created_at: String,
    pub entry_hash: String,
}

/// 開発用の既定CORSオリジン。本番では `ALLOWED_ORIGINS` で上書きする。
const DEV_ALLOWED_ORIGINS: [&str; 3] = [
    "http://localhost:8080",
    "http://127.0.0.1:8080",
    "http://[::1]:8080",
];

/// ブラウザの `Origin` は `scheme://host[:port]` 形式で送られる。
/// `null` はどの実オリジンとも完全一致せず、設定ミスとして無視する。
/// scheme のない設定値もどのリクエストにも一致しないため無視する。
fn is_origin_shape(origin: &str) -> bool {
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
fn redact_origin(origin: &str) -> &'static str {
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
const DEFAULT_IPFS_GATEWAYS: [&str; 3] = [
    "https://ipfs.io/ipfs/{cid}",
    "https://gateway.pinata.cloud/ipfs/{cid}",
    "https://{cid}.ipfs.dweb.link",
];

const DEFAULT_IPFS_TIMEOUT_SECS: u64 = 15;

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

/// 期限到達済みの未確定通報をまとめて確定する。自動ワーカーと手動操作の共通処理。
/// ロック取得は完了まで待つ（呼び出し側で上限を設けたい場合は `finalize_due_reports_with_wait` を使う）。
pub async fn finalize_due_reports(db: &Connection) -> Result<usize, AppError> {
    let guard = write_lock(db).await?.lock_owned().await;
    // 手動確定はメトリクスを持たないため None（成功件数の計上は自動ワーカー側で行う）。
    finalize_due_reports_with_guard(db, guard, None).await
}

/// 取得済みの write_lock ガードで期限切れ通報を確定する。
/// 一件ごとの BEGIN/COMMIT はガードを保持したまま回し、SQL はタイムアウトなしで完了まで待つ。
/// 一件が失敗しても既に COMMIT 済みの件数は失わず、成功件と失敗件を別々に計上する。
async fn finalize_due_reports_with_guard(
    db: &Connection,
    guard: tokio::sync::OwnedMutexGuard<()>,
    metrics: Option<&Metrics>,
) -> Result<usize, AppError> {
    let mut rows = db
        .query(
            "SELECT r.report_id FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE c.status = 'Reported'
               AND r.concluded_at IS NULL
               AND datetime('now') >= COALESCE(r.deadline_at, datetime(r.created_at, '+7 days'))",
            (),
        )
        .await?;
    let mut report_ids = Vec::new();
    while let Some(row) = rows.next().await? {
        let report_id: i64 = row.get(0)?;
        report_ids.push(report_id);
    }
    // read-then-BEGIN 順序を他箇所と統一するため、BEGIN 前にカーソルを閉じる。
    drop(rows);

    let mut finalized = 0usize;
    let mut failed = 0usize;
    let mut guard = guard;
    let total_reports = report_ids.len();
    for (index, report_id) in report_ids.into_iter().enumerate() {
        let (next_guard, tx) = match begin_write_tx_sql_with_guard(db, guard).await {
            Ok(pair) => pair,
            Err(error) => {
                // ADR-0013 P4: BEGIN 失敗後は残件すべてをスキップ扱いとして計上する。
                // 旧実装は 1 件しか加算しておらず、未処理件数がメトリクスから消えていた。
                let skipped = total_reports - index;
                failed += skipped;
                note_finalizer_failures(metrics, skipped);
                tracing::warn!(
                    "Moderation finalization BEGIN failed; skipped {} remaining report(s): {}",
                    skipped,
                    error
                );
                break;
            }
        };
        if let Err(error) = process_report_conclusion(&tx, report_id).await {
            // tx は drop されロールバックする。ここまでの COMMIT 済み件数は維持する。
            failed += 1;
            note_finalizer_failure(metrics);
            tracing::warn!(
                "Moderation finalization failed for report {report_id}: {}",
                error
            );
            guard = next_guard;
            continue;
        }
        match tx.commit().await {
            Ok(()) => {
                finalized += 1;
                // 一件 COMMIT ごとに成功を計上する。失敗件は finalizer_failures へ分離する。
                if let Some(metrics) = metrics {
                    note_finalizer_success(metrics, 1);
                }
            }
            Err(error) => {
                failed += 1;
                note_finalizer_failure(metrics);
                tracing::warn!(
                    "Moderation finalization COMMIT failed for report {report_id}: {}",
                    error
                );
            }
        }
        guard = next_guard;
        // 多数の通報をまとめて確定する間も executor を譲り、停止通知や
        // タイマーが進めるようにする（ロックガードは保持したまま）。
        tokio::task::yield_now().await;
    }
    if failed == 0
        && finalized == 0
        && let Some(metrics) = metrics
    {
        // 成功 0 件の記録は対象 0 件のときだけ。failed > 0（＝対象はあるが
        // 一件も確定できなかった）場合は finalizer_failures へ加算するだけに留め、
        // note_finalizer_success(0) を呼ばない。成功件は COMMIT ごとに既に計上済み。
        note_finalizer_success(metrics, 0);
    }
    Ok(finalized)
}

/// purge と同じ 2 段構造で自動確定する。
/// `lock_wait` は write_lock 取得だけに適用し、取得後の SQL は完了まで待つ。
/// `Ok(None)` はロックがビジーでスキップしたことを表す（SELECT や COMMIT の遅延ではない）。
async fn finalize_due_reports_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
    metrics: &Metrics,
) -> Result<Option<usize>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    finalize_due_reports_with_guard(db, guard, Some(metrics))
        .await
        .map(Some)
}

/// 周期タスクが書き込みロックの取得で待ち続けると、後続の書き込みも
/// ロック待ちのキューに並んで詰まるため、周期回収だけは短時間で諦める。
const PURGE_LOCK_WAIT: Duration = Duration::from_secs(2);

/// 起動時の回収も無期限に write_lock を待つと、同じプロセスのロック保持中に
/// `finalizer.await` が止まり起動・停止が固まるため上限を設ける。
/// タイムアウト時は warn を出して回収をスキップし起動を続行する。
const STARTUP_LOCK_WAIT: Duration = Duration::from_secs(30);

/// 期限切れリフレッシュトークンを削除する。期限切れレコードは認証に使えず、
/// 保持しても盗用検知の意味がないため、定期的に回収してDBの増大を防ぐ。
/// `lock_wait` は write_lock 取得だけに適用し、取得後の SQL は完了まで待つ。
/// `Ok(None)` はロックがビジーでスキップしたことを表す。
async fn purge_expired_refresh_tokens_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
) -> Result<Option<u64>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    // `expires_at` は chrono の to_rfc3339()（小数秒 0/3/6/9 桁・タイムゾーン表記は
    // Z / +HH:MM）で保存されるため、文字列の辞書順比較では表記の差で前後が逆転する。
    // ここでは SQLite の datetime() で両辺を UTC の SQL datetime に正規化して比較する。
    // Rust 側で全行を読んでパースする方式もあり得るが、書き込みロック保持中に
    // 全走査するのはコストが大きく、既存の ban 判定などと同じ SQL 側正規化を採用した
    // （lib.rs の ensure_user_not_banned と同じ方針）。秒未満の切り捨ては単調なので
    // 実際に期限切れのトークンが取り残されることはなく、高々 1 秒早く回収されるだけ。
    let now = chrono::Utc::now().to_rfc3339();
    let (_write_guard, tx) = begin_write_tx_sql_with_guard(db, guard).await?;
    tx.execute(
        "DELETE FROM refresh_tokens WHERE datetime(expires_at) <= datetime(?)",
        [now],
    )
    .await?;
    let deleted = tx.changes();
    tx.commit().await?;
    Ok(Some(deleted))
}

/// 周期用: ロック取得だけ `PURGE_LOCK_WAIT` を待ち、ビジーならスキップする。
async fn purge_expired_refresh_tokens(db: &Connection) -> Result<Option<u64>, AppError> {
    purge_expired_refresh_tokens_with_wait(db, Some(PURGE_LOCK_WAIT)).await
}

/// revoked_sessions の purge に使う共通カットオフ（DB とメモリで同じ閾値を使う単一情報源）。
fn revoked_session_purge_cutoff() -> String {
    let cutoff = chrono::Utc::now() - chrono::Duration::seconds(oidc::SESSION_TTL_SECS + 60);
    cutoff.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 古い失効 sid を回収する。失効sid を持つ JWT は最大 SESSION_TTL_SECS で
/// 期限切れになるため、それより古いレコードを削除しても失効は復活しない。
/// リフレッシュ時は常に新しい sid が発行されるため再利用の心配もない。
#[cfg(test)]
async fn purge_stale_revoked_sessions_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
) -> Result<Option<u64>, AppError> {
    purge_stale_revoked_sessions_with_cache(db, lock_wait, None).await
}

/// DB の DELETE が成功したとき、同じカットオフで削除された sid を positive-only
/// キャッシュ（メモリの revoked_sessions）からも反映的に削除する。
///
/// DB が正本なので `is_session_revoked` の miss 時 DB 照会は維持する。コミット前に
/// 削除対象 sid を読み取り、コミット成功後だけメモリへ反映する（purge 失敗時は
/// キャッシュを残す）。`cache = None` の既存呼び出しは DB のみを回収する。
async fn purge_stale_revoked_sessions_with_cache(
    db: &Connection,
    lock_wait: Option<Duration>,
    cache: Option<&Mutex<HashSet<String>>>,
) -> Result<Option<u64>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    let cutoff = revoked_session_purge_cutoff();
    // write_lock ガードを保持しているため、この読み取りと後続 DELETE の間に
    // 他ライターが BEGIN して割り込むことはない。
    let mut stale_sids = Vec::new();
    if cache.is_some() {
        let mut rows = db
            .query(
                "SELECT sid FROM revoked_sessions WHERE revoked_at <= ?",
                [cutoff.clone()],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            stale_sids.push(row.get::<String>(0)?);
        }
    }
    let (_write_guard, tx) = begin_write_tx_sql_with_guard(db, guard).await?;
    tx.execute(
        "DELETE FROM revoked_sessions WHERE revoked_at <= ?",
        [cutoff],
    )
    .await?;
    let deleted = tx.changes();
    tx.commit().await?;
    if let Some(cache) = cache {
        let mut sessions = cache
            .lock()
            .map_err(|_| AppError::Internal("session store is poisoned".to_string()))?;
        for sid in stale_sids {
            sessions.remove(&sid);
        }
    }
    Ok(Some(deleted))
}

/// 周期用: ロック取得だけ `PURGE_LOCK_WAIT` を待ち、ビジーならスキップする。
#[cfg(test)]
async fn purge_stale_revoked_sessions(db: &Connection) -> Result<Option<u64>, AppError> {
    purge_stale_revoked_sessions_with_wait(db, Some(PURGE_LOCK_WAIT)).await
}

/// 失効レコードの共通保持期間（秒）。リフレッシュトークンの有効期間
/// （`oidc::REFRESH_TTL_SECS` = 30 日）に 60 秒のマージンを加えた値。
/// `revoked_subs` は refresh のセッション延長拒否にも使うため、
/// refresh token が有効な 30 日間は失効閾値を残さないと失効が復活する。
/// セッション TTL（24h）だけでは refresh の残存期間をカバーできない。
const REVOCATION_RETENTION_SECS: i64 = 30 * 24 * 60 * 60 + 60;

/// 古い sub 失効閾値を回収する。閾値より前に発行された JWT は最大
/// SESSION_TTL_SECS で期限切れになるが、未使用の refresh token は
/// REFRESH_TTL_SECS（30 日）残るため、その期間は失効閾値を保持する。
/// 共通保持期間（REVOCATION_RETENTION_SECS）より古い閾値だけが不要になる。
async fn purge_stale_revoked_subs_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
) -> Result<Option<u64>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    let cutoff = chrono::Utc::now().timestamp() - REVOCATION_RETENTION_SECS;
    let (_write_guard, tx) = begin_write_tx_sql_with_guard(db, guard).await?;
    tx.execute("DELETE FROM revoked_subs WHERE revoked_at <= ?", [cutoff])
        .await?;
    let deleted = tx.changes();
    tx.commit().await?;
    Ok(Some(deleted))
}

/// 周期用: ロック取得だけ `PURGE_LOCK_WAIT` を待ち、ビジーならスキップする。
async fn purge_stale_revoked_subs(db: &Connection) -> Result<Option<u64>, AppError> {
    purge_stale_revoked_subs_with_wait(db, Some(PURGE_LOCK_WAIT)).await
}

/// 1 回の回収処理が成功したことを finalizer メトリクスへ反映する。
/// 件数だけを加算し、レコードの値や CID は一切保持しない。
fn note_finalizer_success(metrics: &Metrics, processed: u64) {
    if processed > 0 {
        metrics
            .finalizer_processed
            .fetch_add(processed, std::sync::atomic::Ordering::Relaxed);
    }
    metrics.finalizer_last_success_secs.store(
        chrono::Utc::now().timestamp().max(0) as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// 一件の自動確定失敗を成功率とは分離して失敗カウンタへ反映する。
fn note_finalizer_failure(metrics: Option<&Metrics>) {
    note_finalizer_failures(metrics, 1);
}

/// ADR-0013 P4: 複数件を一括でスキップしたときの失敗数をまとめて計上する。
fn note_finalizer_failures(metrics: Option<&Metrics>, count: usize) {
    if let Some(metrics) = metrics
        && count > 0
    {
        metrics
            .finalizer_failures
            .fetch_add(count as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 周期 tick でキー付きレート制限の古い IP キーを回収する。
///
/// governor 0.10.4 の `retain_recent()` は、バケットが初期状態と区別できない
/// （=直近の利用から十分な時間が経過した）キーを破棄する。続く
/// `shrink_to_fit()` でバッキング store の容量も縮める。キー数はメトリクスへ
/// 記録し、IP キーの単調増加を監視できるようにする。
fn sweep_rate_limiter_keys(rate_limit: Option<&RateLimitState>, metrics: &Metrics) {
    let Some(limit) = rate_limit else {
        return;
    };
    limit.limiter.retain_recent();
    limit.limiter.shrink_to_fit();
    if limit.limiter.len() >= limit.max_keys {
        tracing::warn!(
            "Rate limiter key count at or above cap {} after sweep; rejecting new checks until keys expire",
            limit.max_keys
        );
    }
    metrics.rate_limiter_keys.store(
        limit.limiter.len() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    metrics
        .rate_limiter_sweeps
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// レート制限キー sweep 専用タスク。finalize 周期とは独立に
/// `interval` ごとに回収する。停止シグナルで終了する。
async fn run_rate_limit_sweeper(
    rate_limit: Option<Arc<RateLimitState>>,
    metrics: Arc<Metrics>,
    mut shutdown: tokio::sync::watch::Receiver<()>,
    interval: Duration,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // 起動直後の即時 tick は消費する
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                sweep_rate_limiter_keys(rate_limit.as_deref(), metrics.as_ref());
            }
            _ = shutdown.changed() => {
                tracing::info!("Rate limit sweeper stopped");
                break;
            }
        }
    }
}

/// 起動中に動作する自動確定ワーカー。停止シグナルで終了する。
/// 周期 finalizer が共有する回収対象（引数数を 7 以下に保つためのまとめ）。
struct FinalizerCleanupContext {
    rate_limit: Option<Arc<RateLimitState>>,
    revoked_sessions: Option<Arc<Mutex<HashSet<String>>>>,
}

#[cfg(test)]
async fn run_moderation_finalizer(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    rate_limit: Option<Arc<RateLimitState>>,
) {
    run_moderation_finalizer_with_cleanup(
        db,
        oidc,
        interval,
        shutdown,
        metrics,
        FinalizerCleanupContext {
            rate_limit,
            revoked_sessions: None,
        },
    )
    .await;
}

/// revoked_sessions の positive-only キャッシュも周期回収の対象にする版。
/// 本番の `run()` は `AppState::revoked_sessions` を渡す。既存シグネチャは維持する。
async fn run_moderation_finalizer_with_cleanup(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    cleanup: FinalizerCleanupContext,
) {
    run_moderation_finalizer_with_startup_wait_and_cleanup(
        db,
        oidc,
        interval,
        STARTUP_LOCK_WAIT,
        shutdown,
        metrics,
        cleanup,
    )
    .await;
}

/// 既存テスト呼び出し互換のラッパー（キャッシュ反映なし）。
#[cfg(test)]
async fn run_moderation_finalizer_with_startup_wait(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    startup_lock_wait: Duration,
    shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    rate_limit: Option<Arc<RateLimitState>>,
) {
    run_moderation_finalizer_with_startup_wait_and_cleanup(
        db,
        oidc,
        interval,
        startup_lock_wait,
        shutdown,
        metrics,
        FinalizerCleanupContext {
            rate_limit,
            revoked_sessions: None,
        },
    )
    .await;
}

/// 本体。起動時ロック待ちの上限を差し替えられるようにしてある（テストは短い値で呼ぶ）。
async fn run_moderation_finalizer_with_startup_wait_and_cleanup(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    startup_lock_wait: Duration,
    mut shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    cleanup: FinalizerCleanupContext,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // 起動直後の即時 tick は消費する

    // 起動前に既に停止通知が出ていれば、ロック取得を試さずに終了する。
    if shutdown.borrow().has_changed() {
        tracing::info!("Moderation finalizer stopped before startup cleanup");
        return;
    }

    // 起動時回収は上限付きで待つ。停止通知が来たら待機を打ち切って起動を続行する。
    // 専用 clone の changed() を使うことで、周期ループが見る shutdown を消費しない。
    let mut startup_shutdown = shutdown.clone();
    tokio::select! {
        _ = startup_shutdown.changed() => {
            tracing::info!("Moderation finalizer stopped during startup cleanup");
            return;
        }
        _ = run_startup_cleanup(
            db.as_ref(),
            oidc.as_ref(),
            startup_lock_wait,
            metrics.as_ref(),
            cleanup.revoked_sessions.as_deref(),
        ) => {}
    }

    // tick 中のロック待ちでも停止通知があれば即座に打ち切る。
    // 専用 clone を使い、外側のループが見る shutdown を消費しないようにする。
    let mut tick_shutdown = shutdown.clone();
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                metrics
                    .finalizer_ticks
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // 機微 API のレート制限は IP キーが増え続けるため、同じ tick で回収する。
                sweep_rate_limiter_keys(cleanup.rate_limit.as_deref(), metrics.as_ref());
                tokio::select! {
                    _ = run_periodic_cleanup(
                        db.as_ref(),
                        oidc.as_ref(),
                        metrics.as_ref(),
                        cleanup.revoked_sessions.as_deref(),
                    ) => {}
                    _ = tick_shutdown.changed() => {
                        tracing::info!("Moderation finalizer stopped");
                        break;
                    }
                }
            }
            _ = shutdown.changed() => {
                tracing::info!("Moderation finalizer stopped");
                break;
            }
        }
    }
}

/// 1 tick 分の周期回収。purge 群は既に 2 段構造で、
/// 自動確定もここで同じ 2 段構造にする。
async fn run_periodic_cleanup(
    db: &Connection,
    oidc: Option<&Arc<oidc::OidcState>>,
    metrics: &Metrics,
    revoked_sessions: Option<&Mutex<HashSet<String>>>,
) {
    // 周期実行は purge 関数側で write_lock 取得だけを短時間待ち、
    // 取得できたら SQL はタイムアウトなしで完了させる（外側からは timeout で包まない）。
    match purge_expired_refresh_tokens(db).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} expired refresh token(s)", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Refresh token purge failed: {}", error);
        }
    }
    match purge_stale_revoked_sessions_with_cache(db, Some(PURGE_LOCK_WAIT), revoked_sessions).await
    {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked session(s)", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked session purge failed: {}", error);
        }
    }
    match purge_stale_revoked_subs(db).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked sub(s)", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked sub purge failed: {}", error);
        }
    }
    // 認証リクエストが来ないままだと register/take の掃除が走らないため、
    // 周期 tick でも期限切れ pending を回収する。
    if let Some(oidc) = oidc {
        let count = oidc.sweep_expired_pending();
        if count > 0 {
            tracing::info!("Purged {} expired OIDC pending authorization(s)", count);
        }
        note_finalizer_success(metrics, count as u64);
    }
    // 周期の自動確定も purge 群と同じ 2 段構造:
    // ロック取得だけ PURGE_LOCK_WAIT で待ち、取得後は SELECT/COMMIT を
    // タイムアウトなしで件数分すべて完了させる。
    // 一件ごとの COMMIT で成功を計上し、失敗件は finalizer_failures へ分離する。
    // "busy" はロック取得を諦めたときだけ警告し、SQL の遅延を誤報しない。
    match finalize_due_reports_with_wait(db, Some(PURGE_LOCK_WAIT), metrics).await {
        Ok(Some(count)) => {
            // 成功件は COMMIT ごとに計上済み。ここでは二重加算しない。
            if count > 0 {
                tracing::info!("Auto-finalized {} moderation report(s)", count);
            }
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization skipped: write lock is busy");
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization failed: {}", error);
        }
    }
}

/// 起動時だけの回収。ロック取得は `lock_wait` で上限を設け、
/// ビジーなら warn を出して次へ進み、起動を止めない。
async fn run_startup_cleanup(
    db: &Connection,
    oidc: Option<&Arc<oidc::OidcState>>,
    lock_wait: Duration,
    metrics: &Metrics,
    revoked_sessions: Option<&Mutex<HashSet<String>>>,
) {
    // 起動時に一度、期限切れリフレッシュトークンを回収する。
    match purge_expired_refresh_tokens_with_wait(db, Some(lock_wait)).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} expired refresh token(s) on startup", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Refresh token purge skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Refresh token purge failed on startup: {}", error);
        }
    }
    match purge_stale_revoked_sessions_with_cache(db, Some(lock_wait), revoked_sessions).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked session(s) on startup", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked session purge skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked session purge failed on startup: {}", error);
        }
    }
    match purge_stale_revoked_subs_with_wait(db, Some(lock_wait)).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked sub(s) on startup", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked sub purge skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked sub purge failed on startup: {}", error);
        }
    }
    // pending はメモリ上にあり再起動時は空だが、register/take 以外の経路でも
    // 期限切れを回収できるよう起動時にも sweep しておく。
    if let Some(oidc) = oidc {
        let count = oidc.sweep_expired_pending();
        if count > 0 {
            tracing::info!(
                "Purged {} expired OIDC pending authorization(s) on startup",
                count
            );
        }
        note_finalizer_success(metrics, count as u64);
    }

    // 最初の tick まで待つと再起動直後の期限切れ通報が最大 interval のあいだ
    // 未確定のまま残るため、起動時にも一度だけ確定処理を走らせる。
    // ロック待ちは上限付きで、取得後は件数分を完了まで処理する。
    // 成功件は COMMIT ごとに計上済みなので、ここでは加算しない。
    match finalize_due_reports_with_wait(db, Some(lock_wait), metrics).await {
        Ok(Some(count)) => {
            if count > 0 {
                tracing::info!("Auto-finalized {} moderation report(s) on startup", count)
            }
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization failed on startup: {}", error);
        }
    }
}

/// readiness: DB が応答し、停止処理中でなければ 200。それ以外は 503。
/// liveness は `/health` のまま（プロセス生存のみ）。
pub async fn readiness(State(state): State<Arc<AppState>>) -> Response {
    if state
        .shutting_down
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "shutting_down"})),
        )
            .into_response();
    }
    match state.db.query("SELECT 1", ()).await {
        Ok(mut rows) => match rows.next().await {
            Ok(Some(_)) => (StatusCode::OK, Json(json!({"status": "ready"}))).into_response(),
            Ok(None) => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"status": "db_unavailable"})),
            )
                .into_response(),
            Err(error) => {
                warn!("Readiness DB query failed: {error}");
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"status": "db_unavailable"})),
                )
                    .into_response()
            }
        },
        Err(error) => {
            warn!("Readiness DB query failed: {error}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"status": "db_unavailable"})),
            )
                .into_response()
        }
    }
}

/// DEC-02: `GET /policy/age` の公開レスポンス。
/// 有効設定値に加え、必須設定値の充足結果を計算値として公開する（非秘密）。
#[derive(Serialize)]
pub struct PublicAgePolicyResponse {
    #[serde(flatten)]
    settings: common::age::AgePolicy,
    configuration_satisfied: bool,
}

/// DEC-02: 有効な年齢判定ポリシー（非秘密設定値）を常時公開する。
pub async fn get_age_policy(State(state): State<Arc<AppState>>) -> Json<PublicAgePolicyResponse> {
    Json(PublicAgePolicyResponse {
        settings: state.age_policy.public_settings().clone(),
        configuration_satisfied: state.age_policy.configuration_satisfied(),
    })
}

pub fn build_router(state: Arc<AppState>) -> Router {
    // CORS と refresh の Origin 検証で同じ許可リストを使う（片方だけ緩い設定にしない）。
    // 環境変数は起動時に read_env で一度だけ読み AppState へ保持済み。
    // テスト／埋め込み利用で明示リストが空のときだけ開発既定を用いる。
    let allowed_origin_values = if state.allowed_origins.is_empty() {
        allowed_origins(None, state.allow_mock_auth)
    } else {
        state.allowed_origins.clone()
    };
    let mut state = state;
    Arc::make_mut(&mut state).allowed_origins = allowed_origin_values.clone();

    // ADR-0013 P4: 全ルート共通のミドルウェアを 1 箇所で定義し、通常ルートと
    // 監視ルートの両方へ同じ順序で適用する。TimeoutLayer は通常ルートの最外側だけへ
    // 追加し、/health /ready /metrics のスクレイプはタイムアウト対象から除外する。
    let make_trace_layer = || {
        // TraceLayer のスパン属性は method / path / status のみ。path はルーティングの
        // テンプレートパスを使い、生 CID やクエリは積まない。既定のイベントは
        // request_id_and_access_log 側へ一本化するため無効化する（OPTIONS も通過する）。
        TraceLayer::new_for_http()
            .make_span_with(|request: &axum::extract::Request| {
                let path = request
                    .extensions()
                    .get::<MatchedPath>()
                    .map(|matched| matched.as_str())
                    // 未マッチ経路は生パスを記録せず固定値へ（ログ注入・属性カーディナリティ抑制）。
                    .unwrap_or("unmatched");
                tracing::info_span!(
                    "http_request",
                    method = %request.method(),
                    path = %path,
                    status = tracing::field::Empty,
                )
            })
            .on_request(())
            .on_response(record_response_status)
            .on_failure(())
            .on_body_chunk(())
            .on_eos(())
    };

    let common_layers_with_ip_gate = |router: Router<Arc<AppState>>| -> Router<Arc<AppState>> {
        router
            // 起動時に解釈して AppState へ保持した EXPOSE_INTERNAL_ERRORS だけを注入する。
            // 環境変数はここでは読まない（per-request 読みの廃止）。
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                inject_expose_internal_errors,
            ))
            .layer(axum::extract::DefaultBodyLimit::max(
                MAX_BODY_BYTES as usize,
            ))
            .layer(from_fn(reject_oversized_body))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                rate_limit_middleware,
            ))
            .layer(from_fn(network::ipv6_only_middleware))
            // IP ゲートの 403 を含む全レスポンスへヘッダーを付与する。
            .layer(from_fn(security_headers))
            // CORS はミドルウェア群の外側に置く。レート超過 429 / IP ゲート 403 の
            // 応答にも ACAO が付き、プリフライトは内側のミドルウェアを通過しない。
            .layer(
                CorsLayer::new()
                    .allow_origin(allowed_origin_values.clone())
                    // refresh Cookie を cross-origin fetch で送るため。許可オリジンは
                    // 上の明示リストのまま（wildcard は絶対に使わない）。
                    .allow_credentials(true)
                    .allow_methods([
                        axum::http::Method::GET,
                        axum::http::Method::POST,
                        axum::http::Method::DELETE,
                    ])
                    .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
                    // クロスオリジンの JS から相関 ID を読めるようにする。
                    // 許可オリジンは上の明示リストのまま（wildcard は使わない）。
                    .expose_headers([header::HeaderName::from_static("x-request-id")]),
            )
            // CORS プリフライトは CorsLayer で短絡し内側の security_headers を通らないため、
            // CorsLayer の外側にもう一段置く。これで 429/403/500/204 に加え
            // プリフライト応答にも nosniff / DENY が付く。二重付与でも同値のため結果は変わらない。
            .layer(from_fn(security_headers))
            // 相関 ID 付与とアクセスログ。CorsLayer の外側なのでプリフライトや
            // 429 / 403 / 413 の短絡レスポンスにも x-request-id が付く。
            .layer(from_fn(request_id_and_access_log))
            // リクエストスパン（属性は method/path/status のみ）。observe_metrics の内側。
            .layer(make_trace_layer())
            // メトリクスは最も外側で観測する。OPTIONS 204 や 429 / 403 / 413 は
            // 内側のミドルウェアで短絡するため、ここで初めて全レスポンスを捕捉できる。
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                observe_metrics,
            ))
    };

    let request_timeout_secs =
        request_timeout_secs_from_env(common::env::read_env("REQUEST_TIMEOUT_SECS"));

    let app = Router::new()
        .route("/auth/login", post(auth_login))
        .route("/auth/verify", post(auth_verify))
        .route("/auth/oidc/start", get(oidc::start))
        .route("/auth/oidc/callback", get(oidc::callback))
        .route("/auth/refresh", post(oidc::refresh))
        .route("/auth/logout", post(logout))
        .route("/auth/backchannel-logout", post(oidc::backchannel_logout))
        .route("/content", get(list_contents))
        .route("/content/upload", post(upload_content))
        .route("/transactions", get(list_transactions))
        .route("/mod/report", post(mod_report))
        .route("/mod/reports", get(list_reports))
        .route("/mod/reports/{report_id}/finalize", post(finalize_report))
        .route("/mod/operators/{user_hash}/ban", post(ban_user))
        .route("/mod/operators/{user_hash}/unban", post(unban_user))
        .route("/mod/content/{cid}/unpin", post(record_unpin))
        .route("/mod/vote", post(mod_vote))
        .route("/mod/stats", get(mod_stats))
        .route("/mod/stats/public", get(public_mod_stats))
        .route("/content/{cid}", get(get_content))
        .route("/content/{cid}/audit", get(get_content_audit))
        .route(
            "/content/{cid}/favorite",
            post(add_favorite).delete(remove_favorite),
        )
        .route("/content/{cid}/support", post(support_creator))
        .route("/payments/orders", post(payments::create_order))
        .route("/payments/orders/{order_id}", get(payments::get_order))
        .route(
            "/payments/orders/{order_id}/bind",
            post(payments::bind_wallet),
        )
        .route(
            "/payments/orders/{order_id}/verify",
            post(payments::verify_order),
        )
        .route("/metrics/client-events", post(client_events))
        .route("/policy/age", get(get_age_policy))
        .route("/me/export", get(export::me_export));

    // ADR-0013 P4: 監視パスを除く全リクエストへ REQUEST_TIMEOUT_SECS（既定30秒）を適用する。
    // observe_metrics の内側（ルート直近）へ積むことで 408 短絡もカウンタへ計上される。
    let app = common_layers_with_ip_gate(app.layer(TimeoutLayer::with_status_code(
        StatusCode::REQUEST_TIMEOUT,
        Duration::from_secs(request_timeout_secs),
    )));

    // 監視パスは同じ共通ミドルウェアを通すが TimeoutLayer は積まない。
    let monitoring = common_layers_with_ip_gate(
        Router::new()
            .route("/health", get(|| async { "ok" }))
            .route("/ready", get(readiness)),
    );

    // ADR-0013 P3: /metrics のみ IPv4 監視ネットワークからもスクレイプ可能とする。
    // 共通ミドルウェアの ipv6_only_middleware を外した専用ルート（IP ゲート対象外）。
    // 公開オリジンへの露出制限は導入側のネットワーク設計で担保する。
    let metrics_route = Router::new()
        .route("/metrics", get(metrics))
        // SEC-01: /metrics にも nosniff / X-Frame-Options / CSP を付与する。
        // is_monitoring 判定により no-store は付与されない（既存契約を維持）。
        .layer(from_fn(security_headers))
        .layer(from_fn(request_id_and_access_log))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            observe_metrics,
        ));

    app.merge(metrics_route).merge(monitoring).with_state(state)
}

/// GET /mod/reports の取得上限。全行を Vec 化しないよう SQL の LIMIT にバインドする。
pub const MAX_REPORT_LIST: i64 = 500;
/// GET /content/{cid}/audit の取得上限。全行を Vec 化しないよう SQL の LIMIT にバインドする。
pub const MAX_AUDIT_LIST: i64 = 500;

#[derive(Serialize, Deserialize)]
pub struct ReportResponse {
    pub report_id: i64,
    pub target_cid: String,
    pub reason: String,
    pub created_at: String,
    pub status: String,
}

pub async fn list_reports(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
) -> Result<Json<Vec<ReportResponse>>, AppError> {
    let mut rows = state
        .db
        .query(
            "SELECT r.report_id, r.target_cid, r.reason, r.created_at, c.status 
             FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE c.status = 'Reported'
             ORDER BY r.created_at DESC
             LIMIT ?",
            libsql::params![MAX_REPORT_LIST],
        )
        .await?;

    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        // DB には全文を保持したまま、一覧レスポンスには要約だけを返す。
        let reason: String = row.get(2)?;
        items.push(ReportResponse {
            report_id: row.get(0)?,
            target_cid: row.get(1)?,
            reason: common::summarize_reason(&reason),
            created_at: row.get(3)?,
            status: row.get(4)?,
        });
    }
    Ok(Json(items))
}

pub async fn list_transactions(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
) -> Result<Json<Vec<TransactionResponse>>, AppError> {
    // 全件返却は不要。認証主体自身が sender / receiver である取引だけを返す
    // （他ユーザー間の取引は漏えいさせない）。export.rs のスコープと同じ基準。
    let sub = claims.sub.clone();
    let mut rows = state
        .db
        .query(
            "SELECT tx_id, cid, sender_hash, receiver_hash, amount, tx_hash, created_at 
             FROM transactions WHERE sender_hash = ? OR receiver_hash = ?
             ORDER BY created_at DESC LIMIT 100",
            libsql::params![sub.clone(), sub],
        )
        .await?;

    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(TransactionResponse {
            tx_id: row.get(0)?,
            cid: row.get(1)?,
            sender_hash: row.get(2)?,
            receiver_hash: row.get(3)?,
            amount: row.get(4)?,
            tx_hash: row.get(5)?,
            created_at: row.get(6)?,
        });
    }
    Ok(Json(items))
}

pub async fn get_content_audit(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<Vec<AuditLogResponse>>, AppError> {
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }

    // 全行を Vec 化しないよう取得件数を MAX_AUDIT_LIST に制限し、
    // 最新 500 件を新しい順（log_id DESC）で返す。
    // 古い行は API からは参照できないため、完全な検証には署名付きエクスポート / DB を使用する。
    // なお本レスポンスは previous_log_hash を含まず reason もマスクされるため、
    // レスポンス単体でのハッシュ連鎖検証は成立しない。
    let mut rows = state
        .db
        .query(
            "SELECT log_id, cid, old_status, new_status, changed_by, reason, created_at, entry_hash 
             FROM content_audit_log WHERE cid = ? ORDER BY log_id DESC
             LIMIT ?",
            libsql::params![cid, MAX_AUDIT_LIST],
        )
        .await?;

    let mut logs = Vec::new();
    while let Some(row) = rows.next().await? {
        // DB には全文を保持したまま、表示用のレスポンスには要約だけを返す。
        // ハッシュ検証に使う entry_hash は DB の生値をそのまま返し、変更しない。
        let reason: Option<String> = row.get(5)?;
        logs.push(AuditLogResponse {
            log_id: row.get(0)?,
            cid: row.get(1)?,
            old_status: row.get(2)?,
            new_status: row.get(3)?,
            changed_by: row.get(4)?,
            reason: reason.map(|text| common::summarize_reason(&text)),
            created_at: row.get(6)?,
            entry_hash: row.get(7)?,
        });
    }
    Ok(Json(logs))
}
/// 開発用モック認証の nonce を発行から5分間、単回消費で保持する。
/// 本番は OIDC 経路 (`state`/`nonce`) を使うため、ここは開発専用。
static MOCK_NONCES: std::sync::LazyLock<Mutex<HashMap<String, std::time::Instant>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
const MOCK_NONCE_TTL: Duration = Duration::from_secs(300);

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
fn verified_age_user_hash(verified: &verified_age::VerifiedAge) -> Result<String, AppError> {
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

/// ログへ出す URL から userinfo と query / fragment を除去する。
/// ゲートウェイ URL に認証情報やトークンが含まれても記録しない。
/// パース失敗時のフォールバックは `scheme://` 形のみ authority を走査し、
/// スキームレス URL（`//` 始まりを含む）は authority 対象外で userinfo を除去しない。
pub fn redact_url(url: &str) -> String {
    // 文字列ベースのフォールバック（set_username/set_password が失敗した
    // cannot-be-a-base URL でも userinfo を確実に落とすために再利用する）。
    fn fallback(url: &str) -> String {
        // 先に authority（scheme:// 直後から最初の '/' まで）だけを切り出して userinfo を
        // 除去し、その後にクエリ/フラグメントを除去する。順序を逆にすると userinfo 内の
        // '?' / '#' がクエリ開始と誤判定され、userinfo の一部が残存する。
        let redacted = if let Some(scheme_end) = url.find("://") {
            let authority_start = scheme_end + 3;
            let rest = &url[authority_start..];
            // authority 内に '@' が無ければ URL 全体をそのまま残す。
            let authority_end = rest.find('/').unwrap_or(rest.len());
            let authority = &rest[..authority_end];
            if let Some(at) = authority.rfind('@') {
                let mut s = String::with_capacity(url.len());
                s.push_str(&url[..authority_start]);
                s.push_str(&rest[at + 1..]);
                s
            } else {
                url.to_string()
            }
        } else {
            url.to_string()
        };
        redacted
            .split(['?', '#'])
            .next()
            .unwrap_or(&redacted)
            .to_string()
    }
    match reqwest::Url::parse(url) {
        Ok(mut parsed) => {
            // cannot-be-a-base URL では set_username/set_password が Err を返し、
            // 無視すると userinfo が残る。失敗時は文字列フォールバックへ倒す。
            if parsed.set_username("").is_err() || parsed.set_password(None).is_err() {
                return fallback(url);
            }
            parsed.set_query(None);
            // フラグメントにもトークン等の秘密が入り得るため除去する。
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => fallback(url),
    }
}

/// `reqwest::Error` の詳細には URL が含まれ得るため、分類だけを返す。
pub(crate) fn describe_reqwest_error(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection failed"
    } else if error.is_body() {
        "body error"
    } else if error.is_decode() {
        "decode error"
    } else {
        "request failed"
    }
}

/// CID を URL パスへ埋め込む前の安全検査。
///
/// `common::is_valid_cid` による厳密形式検証（CIDv0: `Qm` + base58 44 文字、
/// CIDv1: `b` + base32lower の varint/version/codec/multihash/digest 検証）へ委譲する。
/// 許可される文字集合と全体長が固定されるため、`/`、`..`、`?`、`#` などの
/// パス・クエリ・フラグメント注入を試みる文字列は厳密形式検証に包含されて拒否される。
pub fn is_safe_cid(cid: &str) -> bool {
    common::is_valid_cid(cid)
}

pub async fn get_content(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Response, AppError> {
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }

    // 一覧と同じく Approve 済みのみ配信する。通報中（Reported）/却下（Rejected）は
    // CID を知っていても直接取得できないようにする（暫定非表示の実効化）。
    // 読取プール接続で読み、rows と checkout ガードをこのスコープで閉じて
    // 後続の IPFS I/O 中は接続を保持しない（書き込み接続とも競合しない）。
    let (expected_checksum, content_kind): (String, String) = {
        let read_guard = state.read_db.acquire().await?;
        let mut rows = read_guard
            .connection()
            .query(
                "SELECT checksum, type FROM contents WHERE cid = ? AND status = 'Approved'",
                [cid.clone()],
            )
            .await?;
        if let Some(row) = rows.next().await? {
            (row.get(0)?, row.get(1)?)
        } else {
            return Err(AppError::NotFound);
        }
    };

    // 保存済みのコンテンツ種別に応じた MIME を返す。
    let response_content_type = if content_kind == "Novel" {
        "text/markdown; charset=utf-8"
    } else {
        "image/jxl"
    };

    // ゲートウェイは設定順に試す。ネットワークエラー（接続失敗・タイムアウト）は
    // 各ゲートウェイを最大 ipfs_max_attempts 回まで再試行する。
    // 2xx 以外の HTTP 応答（3xx を含む）は次のゲートウェイへフェイルオーバーする。
    // HTTP クライアントは Policy::none() でリダイレクトを追従しないため、
    // 3xx の Location 先へは接続せず、3xx はエラーとして扱う。
    // サイズ超過・チェックサム不一致は即拒否する。
    // すべて失敗した場合は 500 を返し、部分的なデータを完全なコンテンツとして返さない。
    let mut last_error = String::new();

    if state.ipfs_gateways.is_empty() {
        last_error = "no IPFS gateways configured".to_string();
    }

    for gateway_template in &state.ipfs_gateways {
        let gateway_url = gateway_template.replace("{cid}", &cid);
        let mut response = None;
        for attempt in 1..=state.ipfs_max_attempts {
            match state
                .http_client
                .get(&gateway_url)
                .timeout(state.ipfs_timeout)
                .send()
                .await
            {
                Ok(res) => {
                    response = Some(res);
                    break;
                }
                Err(error) => {
                    last_error = format!(
                        "{}: {} (attempt {}/{})",
                        redact_url(&gateway_url),
                        describe_reqwest_error(&error),
                        attempt,
                        state.ipfs_max_attempts
                    );
                }
            }
        }
        let Some(mut response) = response else {
            continue;
        };
        if response.status().is_success() {
            const MAX_CONTENT_BYTES: usize = 10 * 1024 * 1024;
            if response
                .content_length()
                .is_some_and(|length| length > MAX_CONTENT_BYTES as u64)
            {
                return Err(AppError::BadRequest(
                    "IPFS content exceeds size limit".to_string(),
                ));
            }
            let mut bytes = Vec::new();
            // ストリーム途中の切断（chunk() のエラー）は即 500 とせず、接続エラーと
            // 同様に last_error へ記録して次のゲートウェイへフェイルオーバーする。
            let mut chunk_error = None;
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        if bytes.len().saturating_add(chunk.len()) > MAX_CONTENT_BYTES {
                            return Err(AppError::BadRequest(
                                "IPFS content exceeds size limit".to_string(),
                            ));
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        chunk_error = Some(describe_reqwest_error(&e));
                        break;
                    }
                }
            }
            if let Some(error) = chunk_error {
                last_error = format!(
                    "{}: Failed to read response body: {}",
                    redact_url(&gateway_url),
                    error
                );
                continue;
            }

            let actual_checksum = sha256_hex(&bytes[..]);
            if actual_checksum != expected_checksum {
                // 本文・チェックサム値は出さず、どの CID / ゲートウェイで
                // 不整合が起きたかだけを記録する（運用監視用）。
                warn!(
                    "IPFS integrity mismatch: cid={} gateway={}",
                    cid,
                    redact_url(&gateway_url)
                );
                return Err(AppError::BadGateway);
            }

            // 取得開始時に Approved を読んだ後も、IPFS I/O の間に mod_report で
            // Reported / Rejected へ更新される可能性がある。レスポンス組み立て直前に
            // 読取プールで status を再 SELECT して最新状態を確認する。
            // Approved でなければ古い判定で返さず 404。
            let current_status: Option<String> = {
                let read_guard = state.read_db.acquire().await?;
                let mut status_rows = read_guard
                    .connection()
                    .query("SELECT status FROM contents WHERE cid = ?", [cid.clone()])
                    .await?;
                if let Some(row) = status_rows.next().await? {
                    row.get::<Option<String>>(0)?
                } else {
                    None
                }
            };
            if current_status.as_deref() != Some("Approved") {
                return Err(AppError::NotFound);
            }

            return Response::builder()
                .header(header::CONTENT_TYPE, response_content_type)
                // ユーザー管理バイトの MIME スニッフィングを防ぐ（HTML として
                // 解釈されると XSS になり得る）。
                .header("X-Content-Type-Options", "nosniff")
                .header("X-Forensic-Checksum", expected_checksum)
                .body(Body::from(bytes))
                .map_err(|e| AppError::Internal(format!("Response build error: {}", e)));
        } else {
            // 3xx を含む 2xx 以外は次のゲートウェイへ切り替える。
            // リダイレクトは無効化済みなので Location 先へは接続しない。
            last_error = format!("{}: HTTP {}", redact_url(&gateway_url), response.status());
        }
    }

    Err(AppError::Internal(format!(
        "All IPFS gateways failed. Last error: {}",
        last_error
    )))
}

/// `GET /content` の省略可能なクエリ。`limit` / `offset` は生の文字列として受け、
/// 純粋関数 `parse_content_query` で安全側の既定値へ正規化する。
#[derive(Debug, Deserialize)]
pub struct ContentQuery {
    pub q: Option<String>,
    pub tag: Option<String>,
    #[serde(rename = "type")]
    pub content_type: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
    /// "1" / "true" のとき、本人のお気に入りのみを返す。
    pub favorite_only: Option<String>,
}

/// 正規化済みの検索条件。`limit` / `offset` は SQL のバインド値として使う整数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentFilter {
    pub q: Option<String>,
    pub tag: Option<String>,
    pub content_type: Option<String>,
    pub limit: i64,
    pub offset: i64,
    pub favorite_only: bool,
}

pub const DEFAULT_CONTENT_LIMIT: i64 = 50;
pub const MAX_CONTENT_LIMIT: i64 = 100;

/// `limit` / `offset` を安全側の既定値へ正規化する純粋関数。
/// 範囲外・非数値の `limit` は 400 にせず既定 50、負・非数値の `offset` は 0 とする。
pub fn parse_pagination(limit: Option<&str>, offset: Option<&str>) -> (i64, i64) {
    let limit = limit
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| (1..=MAX_CONTENT_LIMIT).contains(value))
        .unwrap_or(DEFAULT_CONTENT_LIMIT);
    let offset = offset
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value >= 0)
        .unwrap_or(0);
    (limit, offset)
}

/// 検索クエリを純粋に解析する。範囲外・非数値の `limit` は 400 にせず既定 50
/// （安全側）へフォールバックする。負・非数値の `offset` は 0 とする。
/// `type` は完全一致を保つため前後の空白を除去しない（未知の値は 0 件になる）。
pub fn parse_content_query(query: &ContentQuery) -> ContentFilter {
    let optional_text = |value: Option<&str>| -> Option<String> {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    };
    let (limit, offset) = parse_pagination(query.limit.as_deref(), query.offset.as_deref());
    // favorite_only は "1" / "true"（大文字小文字・前後空白を無視）だけを真とし、
    // それ以外は安全側の false（絞り込みなし）として扱う。
    let favorite_only = query
        .favorite_only
        .as_deref()
        .is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true"));
    ContentFilter {
        q: optional_text(query.q.as_deref()),
        tag: optional_text(query.tag.as_deref()),
        content_type: query
            .content_type
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(ToString::to_string),
        limit,
        offset,
        favorite_only,
    }
}

/// LIKE パターン内のワイルドカード（`%` / `_`）とエスケープ文字自身（`\`）を
/// リテラルとして扱う。SQL 側では必ず `ESCAPE '\'` と併用する。
pub fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '%' => escaped.push_str("\\%"),
            '_' => escaped.push_str("\\_"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// `GET /content` の SQL 文とバインド値を組み立てる純粋関数。
/// ユーザー入力は SQL 文へ一切埋め込まず、すべてバインドパラメータで渡す。
/// `viewer_sub` は is_favorite の判定と favorite_only の絞り込みにだけ使い、
/// ログやエラー応答へは出力しない。
pub fn build_content_query(
    filter: &ContentFilter,
    viewer_sub: &str,
) -> (String, Vec<libsql::Value>) {
    // JOIN するとお気に入りの重複行でページング件数が壊れるため、相関 EXISTS
    // で判定する（重複行を作らず、favorite_only のときだけ favorites を参照）。
    let mut sql = String::from(
        // price は外部データ取込等で NULL になり得る。一覧は i64 で返すため
        // COALESCE で 0（購入不可）に読み替え、エクスポート側の Option<i64> と
        // 経路を揃える。JOIN / WHERE / ORDER には影響しない。
        "SELECT cid, checksum, type, status, COALESCE(price, 0) AS price, title, description, tags, \
         EXISTS (SELECT 1 FROM favorites f WHERE f.cid = contents.cid AND f.user_hash = ?) AS is_favorite \
         FROM contents WHERE status = 'Approved'",
    );
    // SELECT 句のプレースホルダが先に来るため、閲覧者の sub を最初に積む。
    let mut params: Vec<libsql::Value> = vec![libsql::Value::Text(viewer_sub.to_string())];

    if let Some(q) = filter.q.as_deref() {
        sql.push_str(" AND (title LIKE ? ESCAPE '\\' OR description LIKE ? ESCAPE '\\')");
        let pattern = format!("%{}%", escape_like(q));
        params.push(libsql::Value::Text(pattern.clone()));
        params.push(libsql::Value::Text(pattern));
    }
    if let Some(tag) = filter.tag.as_deref() {
        // tags はカンマ区切り。先頭タグと、カンマに続くタグの前方一致を許す。
        sql.push_str(" AND (tags LIKE ? ESCAPE '\\' OR tags LIKE ? ESCAPE '\\')");
        let escaped = escape_like(tag);
        params.push(libsql::Value::Text(format!("{escaped}%")));
        params.push(libsql::Value::Text(format!("%,{escaped}%")));
    }
    if let Some(kind) = filter.content_type.as_deref() {
        sql.push_str(" AND type = ?");
        params.push(libsql::Value::Text(kind.to_string()));
    }
    if filter.favorite_only {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM favorites ff WHERE ff.cid = contents.cid AND ff.user_hash = ?)",
        );
        params.push(libsql::Value::Text(viewer_sub.to_string()));
    }
    sql.push_str(" ORDER BY created_at DESC LIMIT ? OFFSET ?");
    params.push(libsql::Value::Integer(filter.limit));
    params.push(libsql::Value::Integer(filter.offset));
    (sql, params)
}

/// 認証必須・Approved 限定・新着順は維持しつつ、省略可能な検索条件を適用する。
/// 各項目の is_favorite は閲覧者（Claims.sub）視点で設定する。
pub async fn list_contents(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Query(query): Query<ContentQuery>,
) -> Result<Json<Vec<ContentMeta>>, AppError> {
    let filter = parse_content_query(&query);
    let (sql, params) = build_content_query(&filter, &claims.sub);
    let mut rows = state.db.query(&sql, params).await?;

    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(ContentMeta {
            cid: row.get(0)?,
            checksum: row.get(1)?,
            content_type: row.get(2)?,
            status: row.get(3)?,
            price: row.get(4)?,
            title: row.get(5)?,
            description: row.get(6)?,
            tags: parse_tags_field(&row.get::<String>(7)?),
            is_favorite: row.get::<i64>(8)? != 0,
        });
    }
    Ok(Json(items))
}

/// お気に入り操作のレスポンス。ユーザー識別子は一切含めない。
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FavoriteResponse {
    pub is_favorite: bool,
}

/// お気に入りの追加 / 削除に共通する処理。
/// ユーザー識別は `Claims.sub` のみ。リクエスト本文やクエリの ID は受け取らない。
/// 既存行への再追加・未登録行の削除はどちらも成功として扱う（冪等）。
/// DB 由来のエラー詳細は sub を含み得るため、公開・ログ出力とも固定文言にする。
/// コンテンツの存在確認（`status = 'Approved'`）と INSERT / DELETE は同じ
/// write_lock 配下の tx で行い、確認後に状態が変わる競合を排除する。
async fn change_favorite(
    state: &Arc<AppState>,
    sub: &str,
    cid: &str,
    add: bool,
) -> Result<FavoriteResponse, AppError> {
    if !is_safe_cid(cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }
    // ロック取得・BEGIN・存在確認・書き込み・COMMIT を一つの tx に載せる。
    // ロック取得 / BEGIN / COMMIT が失敗しても DB 詳細を出さず固定文言で返す。
    let (_write_guard, tx) = begin_write_tx(&state.db)
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    let exists = {
        let mut rows = tx
            .query(
                "SELECT 1 FROM contents WHERE cid = ? AND status = 'Approved'",
                [cid.to_string()],
            )
            .await
            .map_err(|_| AppError::Internal("favorite lookup failed".to_string()))?;
        rows.next()
            .await
            .map_err(|_| AppError::Internal("favorite lookup failed".to_string()))?
            .is_some()
    };
    if !exists {
        // 存在しない / Approved でないコンテンツの有無を識別子で区別しない。
        return Err(AppError::NotFound);
    }
    if add {
        tx.execute(
            "INSERT OR IGNORE INTO favorites (user_hash, cid) VALUES (?, ?)",
            (sub.to_string(), cid.to_string()),
        )
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    } else {
        tx.execute(
            "DELETE FROM favorites WHERE user_hash = ? AND cid = ?",
            (sub.to_string(), cid.to_string()),
        )
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    }
    tx.commit()
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    Ok(FavoriteResponse { is_favorite: add })
}

/// `POST /content/{cid}/favorite`: 認証済みユーザーが自分の sub でお気に入りを追加する。
pub async fn add_favorite(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<FavoriteResponse>, AppError> {
    Ok(Json(
        change_favorite(&state, &claims.sub, &cid, true).await?,
    ))
}

/// `DELETE /content/{cid}/favorite`: 認証済みユーザーが自分の sub のお気に入りを削除する。
pub async fn remove_favorite(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<FavoriteResponse>, AppError> {
    Ok(Json(
        change_favorite(&state, &claims.sub, &cid, false).await?,
    ))
}

/// 支援APIは無効化している。模擬支援記録はチェーン送金の検証を欠き支払証明に
/// ならないため、JPYC送金検証の実装まで常に 501 を返す。
/// 認証は維持し、未認証アクセスには従来どおり 401 を返す。
pub async fn support_creator(
    _claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<String>, AppError> {
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }
    Err(AppError::NotImplemented(
        "Support API is disabled until JPYC settlement is implemented".to_string(),
    ))
}

pub async fn update_content_status(
    tx: &libsql::Transaction,
    cid: &str,
    new_status: &str,
    changed_by: &str,
    reason: &str,
) -> Result<(), AppError> {
    // 1. Get current status and latest log hash for chaining
    let mut rows = tx
        .query("SELECT status FROM contents WHERE cid = ?", [cid])
        .await?;
    let old_status: String = if let Some(row) = rows.next().await? {
        row.get(0)?
    } else {
        return Err(AppError::NotFound);
    };
    // 1 行読んだ時点で Rows を明示的に解放してから tx.execute を発行する。
    // migration.rs と同じ read-then-write 順序に統一する。
    drop(rows);

    let mut log_rows = tx
        .query(
            "SELECT entry_hash FROM content_audit_log ORDER BY log_id DESC LIMIT 1",
            (),
        )
        .await?;
    let previous_log_hash = if let Some(row) = log_rows.next().await? {
        row.get(0)?
    } else {
        "GENESIS_HASH".to_string()
    };
    drop(log_rows);

    let entry = common::AuditLogEntry {
        log_id: None,
        cid: cid.to_string(),
        old_status: old_status.clone(),
        new_status: new_status.to_string(),
        changed_by: changed_by.to_string(),
        reason: reason.to_string(),
        previous_log_hash: previous_log_hash.clone(),
    };
    let entry_hash = entry.calculate_hash_v2();

    // 2. Perform updates
    tx.execute(
        "UPDATE contents SET status = ? WHERE cid = ?",
        [new_status, cid],
    )
    .await?;

    tx.execute(
        "INSERT INTO content_audit_log (cid, old_status, new_status, changed_by, reason, previous_log_hash, entry_hash) VALUES (?, ?, ?, ?, ?, ?, ?)",
        (cid, old_status, new_status, changed_by, reason, previous_log_hash, entry_hash),
    ).await?;

    Ok(())
}

pub async fn mod_report(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
    Json(report): Json<Report>,
) -> Result<Json<bool>, AppError> {
    if !is_safe_cid(&report.target_cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }
    // Free-text reason guard: reject empty input and oversized payloads
    // before touching the DB. The exact moderation policy is pending
    // ADR-0004; this only enforces basic input hygiene.
    let reason = report.reason.trim();
    if reason.is_empty() || reason.len() > common::MAX_REPORT_REASON_BYTES {
        return Err(AppError::BadRequest("Invalid report reason".to_string()));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;

    // The target must exist and must not already be under review. Duplicate
    // reports while a review is pending would create parallel report rows
    // that all resolve against the same content status.
    let mut rows = tx
        .query(
            "SELECT status FROM contents WHERE cid = ?",
            [report.target_cid.clone()],
        )
        .await?;
    let current_status: String = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => return Err(AppError::NotFound),
    };
    // 1 行読取後に明示的に解放してから後続の tx.query / tx.execute を発行する。
    // 他ハンドラと read-then-write 順序を統一する（ADR-0013 P4 item9）。
    drop(rows);
    if current_status == "Reported" {
        return Err(AppError::BadRequest(
            "Content is already under review".to_string(),
        ));
    }

    // ADR-0004: 確定から30日以内の再通報は異議として受理する。
    // 元の確定を上書きせず、新しい通報行を appeal_of で関連付ける。
    let mut prior_rows = tx
        .query(
            "SELECT report_id, created_at FROM reports
             WHERE target_cid = ? AND concluded_at IS NOT NULL
               AND datetime('now') <= datetime(concluded_at, '+30 days')
             ORDER BY concluded_at DESC, report_id DESC LIMIT 1",
            [report.target_cid.clone()],
        )
        .await?;
    let (appeal_of, prior_created_at): (Option<i64>, Option<String>) =
        match prior_rows.next().await? {
            Some(row) => (Some(row.get(0)?), row.get(1)?),
            None => (None, None),
        };
    drop(prior_rows);

    // ADR-0004 R2-AUTHZ: 異議（appeal_of 付き再通報）は元通報者または
    // コンテンツ所有者だけが申し立てられる。それ以外の主体は 403 の固定文言で拒否する。
    // reports 表に reporter_hash 列はないため、元通報者は通報時に更新された
    // content_audit_log の changed_by（reason が "User report:" の行）から導出する。
    // appeal_of が指す通報に紐づく通報者を特定するため、その通報の created_at に
    // 最も近い監査行を選ぶ（CID 内で最古の行を選ぶと別審査の通報者を誤認する）。
    // 監査行が存在しない（既存データ）場合は fail-closed で所有者のみを受理する。
    if appeal_of.is_some() {
        let mut owner_rows = tx
            .query(
                "SELECT owner_hash FROM contents WHERE cid = ?",
                [report.target_cid.clone()],
            )
            .await?;
        let owner_hash: Option<String> = match owner_rows.next().await? {
            Some(row) => row.get(0)?,
            None => None,
        };
        drop(owner_rows);
        let is_content_owner = owner_hash.as_deref() == Some(_claims.sub.as_str());

        // created_at が欠損しているとき julianday('') は NULL となり距離比較が無効化され、
        // 最古の監査行を誤って元通報者と認めてしまう。fail-closed で所有者のみ受理する。
        let prior_reporter: Option<String> = if let Some(created_at) = &prior_created_at {
            let mut reporter_rows = tx
                .query(
                    "SELECT changed_by FROM content_audit_log
                     WHERE cid = ? AND reason LIKE 'User report:%'
                     ORDER BY abs(julianday(created_at) - julianday(?)) ASC, log_id ASC LIMIT 1",
                    [report.target_cid.clone(), created_at.clone()],
                )
                .await?;
            // changed_by は NULL 許容列のため Option で読む。
            let reporter = match reporter_rows.next().await? {
                Some(row) => row.get(0)?,
                None => None,
            };
            drop(reporter_rows);
            reporter
        } else {
            None
        };
        let is_prior_reporter = prior_reporter.as_deref() == Some(_claims.sub.as_str());

        if !is_content_owner && !is_prior_reporter {
            return Err(AppError::Forbidden(
                "Appeal is restricted to the original reporter or content owner".to_string(),
            ));
        }

        // 同一 CID の異議は 30 日以内に 1 回まで。直近 30 日以内に異議が
        // 登録済みなら、追加の異議は 403 の固定文言で拒否する（運用者承認の代理）。
        let mut appeal_rows = tx
            .query(
                "SELECT COUNT(*) FROM reports
                 WHERE target_cid = ? AND appeal_of IS NOT NULL
                   AND datetime('now') <= datetime(created_at, '+30 days')",
                [report.target_cid.clone()],
            )
            .await?;
        let recent_appeals: i64 = match appeal_rows.next().await? {
            Some(row) => row.get(0)?,
            None => 0,
        };
        drop(appeal_rows);
        if recent_appeals > 0 {
            return Err(AppError::Forbidden(
                "Appeal cooldown: only one appeal per CID within 30 days".to_string(),
            ));
        }
    }

    match appeal_of {
        Some(prior_id) => {
            tx.execute(
                "INSERT INTO reports (target_cid, reason, deadline_at, appeal_of)
                 VALUES (?, ?, datetime('now', '+7 days'), ?)",
                (report.target_cid.clone(), reason.to_string(), prior_id),
            )
            .await
        }
        None => {
            tx.execute(
                "INSERT INTO reports (target_cid, reason, deadline_at)
                 VALUES (?, ?, datetime('now', '+7 days'))",
                (report.target_cid.clone(), reason.to_string()),
            )
            .await
        }
    }
    .map_err(|e| AppError::Internal(format!("DB Insert failed: {}", e)))?;

    let audit_reason = if appeal_of.is_some() {
        format!("ADR-0004 appeal filed: {}", reason)
    } else {
        format!("User report: {}", reason)
    };

    // Use forensic helper to update status and log it
    update_content_status(
        &tx,
        &report.target_cid,
        "Reported",
        &_claims.sub, // The reporter's hash
        &audit_reason,
    )
    .await?;

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;

    Ok(Json(true))
}

/// 票数集計で「現在 BAN 中の投票者」を除外するための共通述語。
///
/// `v` = votes, `u` = users の別名で使う。判定は `ensure_user_not_banned` と同じ:
/// BAN は `is_banned = TRUE` かつ `ban_until` が NULL（無期限）または未来。
/// 期限切れ（`ban_until <= now`）は判定上 BAN 解除済みなので票を残す。
/// `users` に該当行がない投票者も BAN 情報がないため票を残す（LEFT JOIN と併用）。
const VOTE_NOT_FROM_BANNED_VOTER_SQL: &str = "(u.user_hash IS NULL OR COALESCE(u.is_banned, FALSE) = FALSE OR (u.ban_until IS NOT NULL AND u.ban_until <= datetime('now')))";

/// ADR-0004: 確定に必要な実効票数（定足数）。
/// 確定処理・理由文字列・統計クエリの3箇所で単一の値として使う。
const QUORUM_VOTES: i64 = 3;

/// ADR-0004: 期限到達済みの通報を集計して確定する。
///
/// - 投票期間（7日。`deadline_at` 未設定時は `created_at + 7 days`）が終わる前は
///   何もしない。3票到達による即時確定は行わない。
/// - 定足数（3票）未達なら通報を棄却し、コンテンツを `Approved` に戻す。
/// - 同数は公開継続リスクを避けて `Rejected` とする。
/// - 確定済み・レビュー対象外の通報は冪等に無視する。
/// - 投票後に BAN された Juror の票は定足数に算入しない（期限切れ BAN は算入する）。
pub async fn process_report_conclusion(
    tx: &libsql::Transaction,
    report_id: i64,
) -> Result<(), AppError> {
    let mut report_rows = tx
        .query(
            "SELECT r.target_cid, c.status, r.concluded_at,
                    CASE WHEN datetime('now') >= COALESCE(r.deadline_at, datetime(r.created_at, '+7 days'))
                         THEN 1 ELSE 0 END AS due
             FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE r.report_id = ?",
            [report_id],
        )
        .await?;

    let (cid, content_status, concluded_at, due) = match report_rows.next().await? {
        Some(row) => {
            let cid: String = row.get(0)?;
            let content_status: String = row.get(1)?;
            let concluded_at: Option<String> = row.get(2)?;
            let due: i64 = row.get(3)?;
            (cid, content_status, concluded_at, due)
        }
        None => return Ok(()),
    };
    // 1 行読んだ時点で Rows を明示的に解放してから後続の tx.execute を発行する。
    // migration.rs と同じ read-then-write 順序に統一する。
    drop(report_rows);

    if due == 0 || content_status != "Reported" || concluded_at.is_some() {
        return Ok(());
    }

    // 1. Tally votes（BAN 済み Juror の票は除外。期限切れ BAN の票は残す）
    let mut rows = tx
        .query(
            &format!(
                "SELECT v.vote_result, COUNT(*) AS cnt
                 FROM votes v
                 LEFT JOIN users u ON u.user_hash = v.voter_hash
                 WHERE v.report_id = ? AND {VOTE_NOT_FROM_BANNED_VOTER_SQL}
                 GROUP BY v.vote_result"
            ),
            [report_id],
        )
        .await?;

    let mut approve_count: i64 = 0;
    let mut reject_count: i64 = 0;

    while let Some(row) = rows.next().await? {
        let result: String = row.get(0)?;
        let count: i64 = row.get(1)?;
        if result == "Approve" {
            approve_count = count;
        } else if result == "Reject" {
            reject_count = count;
        }
    }
    // 集計用カーソルも更新前に解放し、読み取りカーソルを残したまま
    // update_content_status / tx.execute を呼ばないようにする。
    drop(rows);

    let total_votes = approve_count + reject_count;
    let (final_status, reason) = if total_votes >= QUORUM_VOTES {
        // ADR-0004: 同数は公開継続リスクを避けて Rejected 側に倒す。
        let status = if reject_count >= approve_count {
            "Rejected"
        } else {
            "Approved"
        };
        (
            status,
            format!(
                "ADR-0004 conclusion: {} Approve, {} Reject",
                approve_count, reject_count
            ),
        )
    } else {
        (
            "Approved",
            format!(
                "ADR-0004 quorum not met: {} votes (need {}); report dismissed",
                total_votes, QUORUM_VOTES
            ),
        )
    };

    update_content_status(tx, &cid, final_status, "SYSTEM_GOVERNANCE", &reason).await?;
    tx.execute(
        "UPDATE reports SET concluded_at = datetime('now') WHERE report_id = ?",
        [report_id],
    )
    .await?;

    Ok(())
}

/// ADR-0004: 期限到達済みの通報を明示的に確定する（HTTP ハンドラ専用）。
/// 手動 finalize は `require_moderation_operator` で運用者に限定し、
/// 未設定・未登録・BAN 済みの主体は 403 で拒否する。
/// スケジューラ経路（`finalize_due_reports*` / `process_report_conclusion`）は
/// 本認可の対象外とし、期限到達済み通報の自動確定は認可なしで継続する。
/// 期限内に呼ばれても早期確定は行わず、何も変更しない。冪等。
pub async fn finalize_report(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(report_id): Path<i64>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    if report_id <= 0 {
        return Err(AppError::BadRequest("Invalid report id".to_string()));
    }
    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM reports WHERE report_id = ?", [report_id])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    // 1 行読んだ時点で Rows を明示的に解放してから process_report_conclusion を発行する。
    // migration.rs と同じ read-then-write 順序に統一する。
    drop(rows);
    process_report_conclusion(&tx, report_id).await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct BanRequest {
    pub reason: String,
    pub duration_days: Option<i64>,
}

#[derive(Deserialize)]
pub struct ModerationActionRequest {
    pub reason: String,
}

/// 運用理由の基本検証。前後空白を除去し、空・過大な入力を拒否する。
fn validated_moderation_reason(reason: &str) -> Result<&str, AppError> {
    let trimmed = reason.trim();
    if trimmed.is_empty() || trimmed.len() > 2000 {
        return Err(AppError::BadRequest(
            "Invalid moderation reason".to_string(),
        ));
    }
    Ok(trimmed)
}

/// ADR-0004: 特権操作はこのデプロイで設定された運用者だけが実行できる。
/// 未設定・BAN済みの主体は拒否する（フェイルクローズ）。
async fn require_moderation_operator(state: &AppState, actor: &str) -> Result<(), AppError> {
    if !state.moderation_operators.contains(actor) {
        return Err(AppError::Forbidden(
            "Moderation operator is not configured for this account".to_string(),
        ));
    }
    ensure_user_not_banned(state.db.as_ref(), actor).await?;
    Ok(())
}

/// 運用判断の記録。DEC-04 の第三者検証可能な監査ではなく、運用ログである。
async fn record_governance_action(
    tx: &libsql::Transaction,
    action: &str,
    target: &str,
    actor: &str,
    reason: &str,
    details: Option<String>,
) -> Result<(), AppError> {
    // 必ず呼び出し側の書き込み tx に載せる（生 Connection は受け取らない）。
    tx.execute(
        "INSERT INTO governance_audit_log (action, target, actor_hash, reason, details)
         VALUES (?, ?, ?, ?, ?)",
        (action, target, actor, reason, details),
    )
    .await?;
    Ok(())
}

/// ADR-0004: 自動BANは行わない。運用者が証跡を確認して判断し、根拠と期間を記録する。
pub async fn ban_user(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(user_hash): Path<String>,
    Json(body): Json<BanRequest>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    let reason = validated_moderation_reason(&body.reason)?;
    let user_hash = user_hash.trim();
    if user_hash.is_empty() {
        return Err(AppError::BadRequest("Invalid user hash".to_string()));
    }
    if let Some(days) = body.duration_days
        && !(1..=3650).contains(&days)
    {
        return Err(AppError::BadRequest("Invalid ban duration".to_string()));
    }
    if user_hash == claims.sub {
        return Err(AppError::BadRequest(
            "Operators cannot ban themselves".to_string(),
        ));
    }

    // BAN 以前に発行された JWT は 24h 有効なまま残るため、sub の失効閾値を
    // 現在時刻で記録して AuthClaims の検証で即座に拒否する。OIDC の
    // back-channel logout と同じ順序・同じヘルパを使う。
    // 再起動窓を塞ぐため、閾値は users 更新と同じ tx で先にコミットする。
    let revoked_at = chrono::Utc::now().timestamp() as usize;

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM users WHERE user_hash = ?", [user_hash])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    // read-then-write 順序を統一するため、書き込み前にカーソルを閉じる。
    drop(rows);
    // 期間付き BAN は ban_until に期限を記録する。NULL は無期限を表す。
    // duration_days は上流で 1..=3650 に検証済みのため文字列連結による SQL 注入はないが、
    // 引数としてバインドして日数を組み立てる。
    // 有効な BAN 済み（0 行）のみ再送として扱い、監査行の重複と期限の暗黙延長を防ぐ。
    // 期限切れの期間付き BAN の再 BAN、および有効な期間付き BAN の無期限化も
    // CAS で許可し、監査行を追加する（同一内容の無期限再送だけをスキップ）。
    // 閾値 UPSERT と下流のトークン消費は両分岐で必ず実行する（未使用トークン残存を防ぐ）。
    let already_banned = if let Some(days) = body.duration_days {
        let updated = tx
            .execute(
                "UPDATE users SET is_banned = TRUE, banned_at = datetime('now'),
                        ban_until = datetime('now', '+' || ? || ' days')
                 WHERE user_hash = ? AND (is_banned = FALSE
                       OR (ban_until IS NOT NULL AND ban_until <= datetime('now')))",
                libsql::params![days, user_hash.to_string()],
            )
            .await?;
        updated == 0
    } else {
        let updated = tx
            .execute(
                "UPDATE users SET is_banned = TRUE, banned_at = datetime('now'), ban_until = NULL
                 WHERE user_hash = ? AND (is_banned = FALSE
                       OR ban_until IS NOT NULL)",
                [user_hash],
            )
            .await?;
        updated == 0
    };
    let details = match body.duration_days {
        Some(days) => Some(format!("{{\"duration_days\":{days}}}")),
        None => Some("{\"indefinite\":true}".to_string()),
    };
    if !already_banned {
        record_governance_action(&tx, "BAN", user_hash, &claims.sub, reason, details).await?;
    }
    // プロセス再起動後も失効を維持するため、DB 側の閾値を users 更新と同じ
    // トランザクションで確定する。より新しい閾値だけを反映し、古い値で
    // 上書きされないようにする。
    tx.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)
         ON CONFLICT(sub) DO UPDATE SET revoked_at = excluded.revoked_at,
             updated_at = CURRENT_TIMESTAMP
         WHERE revoked_subs.revoked_at < excluded.revoked_at",
        (user_hash.to_string(), revoked_at as i64),
    )
    .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    // 下流の revoke_refresh_tokens_for_sub が同じ write_lock を取得するため、
    // ここで明示的に解放しないと自己デッドロックする。
    drop(_write_guard);

    // コミット後にメモリの失効閾値を更新する。DB 側が先に確定しているため、
    // メモリ更新が失敗しても再起動後は DB の閾値で失効が維持される。
    // DB の UPSERT と同じ単調性をメモリにも適用する（unban_user と同契約）。
    // 古い閾値で上書きすると /auth/refresh が iat を小さく採番し、
    // 発行直後の新 JWT が失効する。
    {
        // メモリ更新失敗は DB 閾値が正本のため警告へ格下げし、
        // 下流の未使用リフレッシュトークン消費を必ず実行する（back-channel と同契約）。
        match state.revoked_subs_before.lock() {
            Ok(mut before) => {
                let entry = before.entry(user_hash.to_string()).or_insert(0);
                *entry = (*entry).max(revoked_at);
            }
            Err(_) => tracing::warn!(
                "revoked_subs_before cache is poisoned; DB threshold remains authoritative"
            ),
        }
    }
    // 失効前に発行された未使用リフレッシュトークンを消費し、refresh からの
    // 迂回（iat = 閾値+1 の JWT 発行）を防ぐ。DB 側の失効が先に確定しているため、
    // 中途失敗で JWT が有効なまま残る窓を縮める。
    // BAN / UNBAN 監査は同一 tx でコミット済み。トークン消費失敗は警告＋カウンタへ
    // 格下げし、再試行で監査行が重複するのを防ぐ（DB 閾値は生きているため迂回不可）。
    if let Err(error) = oidc::revoke_refresh_tokens_for_sub(&state, user_hash).await {
        state
            .metrics
            .token_cleanup_failures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::warn!("post-revocation refresh token cleanup failed: {error}");
    }
    Ok(Json(true))
}

/// 誤BANの回復。異議申立て後の運用判断として記録する。
pub async fn unban_user(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(user_hash): Path<String>,
    Json(body): Json<ModerationActionRequest>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    let reason = validated_moderation_reason(&body.reason)?;
    let user_hash = user_hash.trim();
    if user_hash.is_empty() {
        return Err(AppError::BadRequest("Invalid user hash".to_string()));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM users WHERE user_hash = ?", [user_hash])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    drop(rows);
    let unbanned = tx
        .execute(
            "UPDATE users SET is_banned = FALSE, banned_at = NULL, ban_until = NULL
             WHERE user_hash = ? AND is_banned = TRUE",
            [user_hash],
        )
        .await?;
    // BAN 由来の失効閾値を削除すると、BAN 以前に発行された JWT（iat <= 旧閾値）が
    // UNBAN を境に復活してしまう。閾値は削除せず、sub epoch を現在時刻へ進めて
    // 旧 JWT を失効のままにする。back-channel logout 由来の閾値も同じ行で保持され、
    // MAX により後退させない。refresh は revoked_subs の存在を理由に拒否され続け、
    // 再認証が新しい iat で閾値を上書きしたときだけセッションが復活する（再ログイン必須）。
    // 既に UNBAN 済み（users UPDATE が 0 行）なら完全な冪等成功とする。
    // 閾値を前進させると再認証済みの有効セッション（iat > 旧閾値）が再送で
    // 失効するため、users 更新・監査・閾値のすべてを変更しない。
    if unbanned == 0 {
        tx.commit().await?;
        return Ok(Json(true));
    }
    // DB を正本として users 更新と同じ tx で確定する。
    let epoch = chrono::Utc::now().timestamp();
    let updated = tx
        .execute(
            "UPDATE revoked_subs SET revoked_at = MAX(revoked_at, ?), updated_at = CURRENT_TIMESTAMP WHERE sub = ?",
            libsql::params![epoch, user_hash.to_string()],
        )
        .await?;
    if updated == 0 {
        // users.is_banned=TRUE なのに revoked_subs 行が無いデータでは UPDATE が
        // 0 件になり、旧 JWT が UNBAN を境に復活してしまう。同じ tx 内で
        // 閾値行を作成し、DB 正本の失効を維持する。
        tx.execute(
            "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)",
            (user_hash.to_string(), epoch),
        )
        .await?;
    }
    record_governance_action(&tx, "UNBAN", user_hash, &claims.sub, reason, None).await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    // DB コミットが先に確定した後に positive-only キャッシュも同じ epoch へ更新する。
    // より新しい閾値が並行して登録されていた場合は上書きしない。
    // DB コミットが正本。ban_user と同じく poison は警告へ格下げし、
    // コミット済みの UNBAN を 500 にしない（再試行で監査行が重複するのを防ぐ）。
    match state.revoked_subs_before.lock() {
        Ok(mut revoked_subs) => {
            let cached = revoked_subs
                .entry(user_hash.to_string())
                .or_insert(epoch as usize);
            *cached = std::cmp::max(*cached, epoch as usize);
        }
        Err(_) => tracing::warn!(
            "revoked_subs_before cache is poisoned; DB threshold remains authoritative"
        ),
    }
    Ok(Json(true))
}

/// ADR-0004 §8: 実際の Pinata ピン解除は手動で行う。ここでは解除判断と理由を記録する。
/// オンチェーン・他ゲートウェイからの削除は保証しない。
pub async fn record_unpin(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(cid): Path<String>,
    Json(body): Json<ModerationActionRequest>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    let reason = validated_moderation_reason(&body.reason)?;
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM contents WHERE cid = ?", [cid.clone()])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    drop(rows);
    // 再送冪等性: 同一 (action,target,actor) の直近レコードが 60 秒以内なら監査を追加しない。
    // BAN/UNBAN と同じ再送セマンティクスを UNPIN にも適用し、unpins 集計の過大計上を防ぐ。
    let mut dup = tx
        .query(
            "SELECT 1 FROM governance_audit_log
             WHERE action = 'UNPIN' AND target = ? AND actor_hash = ?
               AND created_at >= datetime('now', '-60 seconds') LIMIT 1",
            (cid.clone(), claims.sub.clone()),
        )
        .await?;
    let already_recorded = dup.next().await?.is_some();
    drop(dup);
    if !already_recorded {
        record_governance_action(&tx, "UNPIN", &cid, &claims.sub, reason, None).await?;
    }
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    Ok(Json(true))
}

/// モデレーション投票の署名対象メッセージ（旧 v1 形式）。
/// 互換性のため残すが、`mod_vote` は v2 のみ受理するためこの形式では投票できない。
#[deprecated(
    note = "v1 vote messages are no longer accepted by mod_vote; use moderation_vote_message_v2"
)]
pub fn moderation_vote_message(report_id: i64, result: &str) -> String {
    json!({"report_id": report_id, "result": result}).to_string()
}

/// モデレーション投票の署名対象メッセージ（v2）。
/// ドメイン分離子と投票者ハッシュを含め、同じ公開鍵で署名したアップロード署名
/// など他プロトコルの署名を投票へ転用（クロスプロトコル再生）できないようにする。
pub fn moderation_vote_message_v2(report_id: i64, result: &str, juror_hash: &str) -> String {
    json!({
        "domain": "moderation-vote-v2",
        "report_id": report_id,
        "result": result,
        "juror_hash": juror_hash
    })
    .to_string()
}

pub async fn mod_vote(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Json(vote): Json<Vote>,
) -> Result<Json<bool>, AppError> {
    if vote.report_id <= 0 || !matches!(vote.result.as_str(), "Approve" | "Reject") {
        return Err(AppError::BadRequest("Invalid vote".to_string()));
    }
    // 0. Security check: Token sub must match juror_hash
    if claims.sub != vote.juror_hash {
        return Err(AppError::Unauthorized("Token sub mismatch".to_string()));
    }
    // ADR-0004: BAN 済み利用者は投票資格を持たない。
    ensure_user_not_banned(&state.db, &claims.sub).await?;

    // 1. Verify Signature (Auditability)
    // v2 のみ受理する。旧形式の署名や他プロトコル由来の署名はここで拒否される。
    let message = moderation_vote_message_v2(vote.report_id, &vote.result, &vote.juror_hash);

    // 空署名は長さ検証前にモックとして受理されないよう明示的に拒否する。
    if vote.signature.is_empty() {
        return Err(AppError::BadRequest("Signature is empty".to_string()));
    }
    let mock_sig = state.allow_mock_auth && is_mock_signature(&vote.signature);

    if !mock_sig
        && !verify_user_signature(
            &state,
            &vote.juror_hash,
            message.as_bytes(),
            &vote.signature,
        )
        .await?
    {
        return Err(AppError::Unauthorized(
            "Invalid digital signature".to_string(),
        ));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;

    // BAN 原子化: 事前 ensure_user_not_banned から write tx 取得の間に BAN が
    // コミットされても votes / signatures を記録しない。write_lock 保持下で
    // auth_verify と同一述語で再読し、有効 BAN なら 403 で拒否する
    // （tx は drop でロールバック）。集計側の BAN 除外は既存どおり維持する。
    let mut ban_rows = tx
        .query(
            "SELECT 1 FROM users
             WHERE user_hash = ?
               AND is_banned = TRUE
               AND (ban_until IS NULL OR ban_until > datetime('now'))",
            [vote.juror_hash.clone()],
        )
        .await?;
    if ban_rows.next().await?.is_some() {
        drop(ban_rows);
        drop(tx);
        drop(_write_guard);
        return Err(AppError::Forbidden("User is banned".to_string()));
    }
    drop(ban_rows);

    // Report must exist, still be under review, and be inside its voting
    // window. Votes on concluded or expired reports are rejected so that a
    // re-tally can never flip an already-decided status.
    let mut report_rows = tx
        .query(
            "SELECT c.status, c.owner_hash,
                    CASE WHEN datetime('now') >= COALESCE(r.deadline_at, datetime(r.created_at, '+7 days'))
                         THEN 1 ELSE 0 END AS expired
             FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE r.report_id = ?",
            [vote.report_id],
        )
        .await?;
    let (target_status, owner_hash, expired) = match report_rows.next().await? {
        Some(row) => {
            let status: String = row.get(0)?;
            let owner_hash: Option<String> = row.get(1)?;
            let expired: i64 = row.get(2)?;
            (status, owner_hash, expired)
        }
        None => return Err(AppError::NotFound),
    };
    // ADR-0013 P4 item9: 1 行読取後にカーソルを閉じてから後続の書き込みへ進む。
    drop(report_rows);
    if target_status != "Reported" {
        return Err(AppError::BadRequest(
            "Report is already concluded".to_string(),
        ));
    }
    if expired == 1 {
        return Err(AppError::BadRequest("Voting period has ended".to_string()));
    }
    // ADR-0004: 対象コンテンツの投稿者は投票できない。
    if owner_hash.as_deref() == Some(vote.juror_hash.as_str()) {
        return Err(AppError::BadRequest(
            "Content owner cannot vote".to_string(),
        ));
    }

    let mut existing_vote = tx
        .query(
            "SELECT 1 FROM votes WHERE report_id = ? AND voter_hash = ? LIMIT 1",
            (vote.report_id, vote.juror_hash.clone()),
        )
        .await?;
    let already_voted = existing_vote.next().await?.is_some();
    drop(existing_vote);
    if already_voted {
        return Err(AppError::BadRequest("Juror has already voted".to_string()));
    }

    // 2. Insert vote record
    tx.execute(
        "INSERT INTO votes (report_id, voter_hash, vote_result) VALUES (?, ?, ?)",
        [
            vote.report_id.to_string(),
            vote.juror_hash.clone(),
            vote.result,
        ],
    )
    .await
    .map_err(|e| AppError::Internal(format!("DB Insert failed: {}", e)))?;

    // 3. Insert signature for auditability
    tx.execute(
        "INSERT INTO signatures (target_id, signer_hash, signature_blob, algorithm) VALUES (?, ?, ?, ?)",
        (format!("vote:{}", vote.report_id), vote.juror_hash, vote.signature, "JPKI-RSASSA-PKCS1-v1_5")
    ).await
        .map_err(|e| AppError::Internal(format!("Signature Insert failed: {}", e)))?;

    // 4. Trigger consensus processing
    process_report_conclusion(&tx, vote.report_id).await?;

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;

    Ok(Json(true))
}

use serde_json::json;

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

/// base58btc エンコード。CIDv0 の生成に使う最小実装（外部依存なし）。
fn base58btc_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let leading_zeros = input.iter().take_while(|&&byte| byte == 0).count();
    let mut bytes = input.to_vec();
    let mut encoded = Vec::new();
    let mut start = leading_zeros;
    while start < bytes.len() {
        let mut carry = 0u32;
        for byte in &mut bytes[start..] {
            let value = carry * 256 + u32::from(*byte);
            *byte = (value / 58) as u8;
            carry = value % 58;
        }
        encoded.push(ALPHABET[carry as usize]);
        while start < bytes.len() && bytes[start] == 0 {
            start += 1;
        }
    }
    let mut result = String::with_capacity(encoded.len() + leading_zeros);
    for _ in 0..leading_zeros {
        result.push('1');
    }
    for byte in encoded.into_iter().rev() {
        result.push(byte as char);
    }
    result
}

/// 開発用モック: データの sha256 から厳密形式を満たす CIDv0 を生成する。
/// multihash = sha2-256(0x12) + 長さ 32(0x20) + digest 32 バイトを base58btc 化する。
/// 同じデータなら同じ CID、異なるデータなら異なる CID になる。
fn mock_cid_for_data(data: &[u8]) -> String {
    let digest = <sha2::Sha256 as sha2::Digest>::digest(data);
    let mut multihash = Vec::with_capacity(34);
    multihash.push(0x12);
    multihash.push(0x20);
    multihash.extend_from_slice(&digest[..]);
    base58btc_encode(&multihash)
}

/// Pinata レスポンスの `IpfsHash` を取り出し、CID 形式を厳密検証する。
/// 外部レスポンスは信頼できないため、`pin_to_ipfs` は必ずこの関数を通す。
fn cid_from_pinata_response(json: &serde_json::Value) -> Result<String, AppError> {
    let cid = json["IpfsHash"]
        .as_str()
        .ok_or_else(|| AppError::Internal("CID not found in Pinata response".to_string()))?;
    if !is_safe_cid(cid) {
        return Err(AppError::Internal(
            "invalid CID in Pinata response".to_string(),
        ));
    }
    Ok(cid.to_string())
}

/// Pinata `/pinning/pinFileToIPFS` レスポンス JSON の最大許容バイト数（64 KiB）。
const MAX_PINATA_RESPONSE_BYTES: usize = 64 * 1024;

/// 外部 Pinata HTTP レスポンスを有界サイズで読み取り JSON として解析する。
///
/// `Content-Length` 事前検査と `chunk()` ストリーミング上限の両方でガードし、
/// 過大レスポンスによるメモリ枯渇を防ぐ。
async fn read_pinata_json_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<serde_json::Value, &'static str> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err("response exceeds size limit");
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "failed to read response body")?
    {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err("response exceeds size limit");
        }
        bytes.extend_from_slice(&chunk);
    }

    serde_json::from_slice(&bytes).map_err(|_| "invalid JSON response")
}

pub async fn pin_to_ipfs(
    state: &AppState,
    data: Vec<u8>,
    filename: &str,
) -> Result<String, AppError> {
    // AppState に保持した起動時確定値だけを参照する（per-request の read_env は廃止）。
    // production_config_errors / doctor と同じ判定で、未設定・非 UTF-8・空白のみ・
    // モック値（前後空白付きを含む）は None として保存されているためモック経路へ流し、
    // 外部 Pinata API への送信を避ける（値はエコーしない）。
    let Some(pinata_jwt) = state.pinata_jwt.as_deref() else {
        return Ok(mock_cid_for_data(&data));
    };

    let form = reqwest::multipart::Form::new().part(
        "file",
        reqwest::multipart::Part::bytes(data).file_name(filename.to_string()),
    );

    let res = state
        .http_client
        .post("https://api.pinata.cloud/pinning/pinFileToIPFS")
        .bearer_auth(pinata_jwt)
        .multipart(form)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| {
            AppError::Internal(format!(
                "Pinata request failed: {}",
                describe_reqwest_error(&e)
            ))
        })?;

    if !res.status().is_success() {
        return Err(AppError::Internal(format!(
            "Pinata upload failed: {}",
            res.status()
        )));
    }

    // ADR-0013 P4: ピン作成成功後にレスポンス検証が失敗すると CID を取得できず
    // upload_content の補償ブロックへ到達しない。ここで孤立ピンを記録し、
    // 手動 cleanup の追跡可能性を確保する（生レスポンス・CID は出さない）。
    let json: serde_json::Value =
        match read_pinata_json_bounded(res, MAX_PINATA_RESPONSE_BYTES).await {
            Ok(json) => json,
            Err(_) => {
                state
                    .metrics
                    .unpin_compensation_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Err(AppError::Internal("Invalid Pinata response".to_string()));
            }
        };

    // 外部レスポンスの IpfsHash は保存前に厳密検証する（不正なら Internal）。
    match cid_from_pinata_response(&json) {
        Ok(cid) => Ok(cid),
        Err(_) => {
            state
                .metrics
                .unpin_compensation_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(AppError::Internal("Invalid Pinata CID".to_string()))
        }
    }
}

/// 実 Pinata へのピン留め後に DB 側の確定が失敗したときの補償。
/// ピンだけが外部に残る孤立を避けるため unpin を一度だけ試みる。
/// トークン値・レスポンス本文・CID はログへ出さず、失敗時は手動解除が必要な
/// 固定文言だけを記録する。アップロード側の元エラーは常にそのまま返す。
async fn compensate_unpin(state: &AppState, cid: &str) {
    // pin_to_ipfs と同じく AppState の起動時確定値だけを参照する（per-request read_env 廃止）。
    let Some(pinata_jwt) = state.pinata_jwt.as_deref() else {
        // モック経路では外部ピンを作っていないため解除不要。
        return;
    };
    // cid は pin_to_ipfs の厳密検証（is_safe_cid）を通した値だけが渡される。
    let url = format!("https://api.pinata.cloud/pinning/unpin/{cid}");
    match state
        .http_client
        .delete(url)
        .bearer_auth(pinata_jwt)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => {
            tracing::info!("Unpin compensation completed");
        }
        _ => {
            state
                .metrics
                .unpin_compensation_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Unpin compensation failed; manual unpin is required");
        }
    }
}

pub async fn upload_content(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    mut multipart: Multipart,
) -> Result<Json<String>, AppError> {
    let mut data = None;
    let mut content_type = None;
    let mut owner_hash = None;
    let mut signature = None;
    // 価格は `contents.price`（SQLite INTEGER）と `Content::price` と同じ64bit整数で扱う。
    // 型を省略すると i32 にフォールバックし、文書化された整数値を不正として拒否する。
    let mut price: i64 = 0;
    let mut price_seen = false;
    // R5-01: 任意メタデータ。未指定時は空文字列として保存する。
    let mut title: Option<String> = None;
    let mut description: Option<String> = None;
    let mut tags: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("Multipart error: {}", e)))?
    {
        let name = field.name().unwrap_or_default().to_string();
        if !matches!(
            name.as_str(),
            "file" | "owner_hash" | "signature" | "price" | "title" | "description" | "tags"
        ) {
            return Err(AppError::BadRequest(format!("Unexpected field: {name}")));
        }
        match name.as_str() {
            "file" => {
                if data.is_some() {
                    return Err(AppError::BadRequest("Duplicate file field".to_string()));
                }
                content_type = field.content_type().map(|s| s.to_string());
                data = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::Internal(format!("Failed to read field: {}", e)))?,
                );
            }
            "owner_hash" => {
                if owner_hash.is_some() {
                    return Err(AppError::BadRequest(
                        "Duplicate owner_hash field".to_string(),
                    ));
                }
                owner_hash = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid owner_hash: {}", e)))?,
                );
            }
            "signature" => {
                if signature.is_some() {
                    return Err(AppError::BadRequest(
                        "Duplicate signature field".to_string(),
                    ));
                }
                signature = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid signature: {}", e)))?,
                );
            }
            "price" => {
                if price_seen {
                    return Err(AppError::BadRequest("Duplicate price field".to_string()));
                }
                price_seen = true;
                price = field
                    .text()
                    .await
                    .map_err(|e| AppError::BadRequest(format!("Invalid price: {e}")))?
                    .parse()
                    .map_err(|_| AppError::BadRequest("price must be an integer".to_string()))?;
                if price < 0 {
                    return Err(AppError::BadRequest(
                        "price must not be negative".to_string(),
                    ));
                }
                // 注文側の上限（MAX_ORDER_JPY）と揃え、注文不可能な価格の登録を防ぐ。
                if price > payments::MAX_ORDER_JPY as i64 {
                    return Err(AppError::BadRequest(format!(
                        "price must not exceed {}",
                        payments::MAX_ORDER_JPY
                    )));
                }
            }
            "title" => {
                if title.is_some() {
                    return Err(AppError::BadRequest("Duplicate title field".to_string()));
                }
                title = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid title: {}", e)))?,
                );
            }
            "description" => {
                if description.is_some() {
                    return Err(AppError::BadRequest(
                        "Duplicate description field".to_string(),
                    ));
                }
                description =
                    Some(field.text().await.map_err(|e| {
                        AppError::BadRequest(format!("Invalid description: {}", e))
                    })?);
            }
            "tags" => {
                if tags.is_some() {
                    return Err(AppError::BadRequest("Duplicate tags field".to_string()));
                }
                tags = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid tags: {}", e)))?,
                );
            }
            _ => {}
        }
    }

    let data = data.ok_or(AppError::BadRequest("Missing file".to_string()))?;
    let owner_hash = owner_hash.ok_or(AppError::BadRequest("Missing owner_hash".to_string()))?;
    let signature = signature.ok_or(AppError::BadRequest("Missing signature".to_string()))?;

    // 0. Security check: Token sub must match owner_hash
    if claims.sub != owner_hash {
        return Err(AppError::Unauthorized("Token sub mismatch".to_string()));
    }

    ensure_user_not_banned(&state.db, &owner_hash).await?;

    let content_kind = validate_upload_content_type(content_type.as_deref())?;
    validate_upload_content(content_kind, &data)?;

    // メタデータは外部へのピン留め前に検証し、超過時は無駄な IPFS 呼び出しを避ける。
    let title = title.unwrap_or_default();
    let description = description.unwrap_or_default();
    let parsed_tags = parse_tags_field(tags.as_deref().unwrap_or(""));
    validate_content_metadata(&title, &description, &parsed_tags)?;
    let stored_tags = parsed_tags.join(",");

    // 1. Verify Signature (dev mock: 256-byte all-zero signature when ALLOW_MOCK_AUTH)
    if signature.is_empty() {
        return Err(AppError::BadRequest("Signature is empty".to_string()));
    }
    let mock_sig = state.allow_mock_auth && is_mock_signature(&signature);
    if !mock_sig && !verify_user_signature(&state, &owner_hash, &data, &signature).await? {
        return Err(AppError::Unauthorized(
            "Invalid digital signature".to_string(),
        ));
    }

    let checksum = sha256_hex(&data[..]);

    // 2. Pin to IPFS with a filename that matches the declared kind
    let filename = if content_kind == "Novel" {
        "upload.md"
    } else {
        "upload.jxl"
    };
    let cid = pin_to_ipfs(&state, data.to_vec(), filename).await?;

    // DB 側の確定が失敗したら外部に残ったピンを解除する。補償の成否にかかわらず
    // 元のエラーを返し、DB 未確定（＝アップロード失敗）を正とする。
    let result: Result<Json<String>, AppError> = async {
        let (_write_guard, tx) = begin_write_tx(&state.db).await?;

        // BAN 原子化: 事前 ensure_user_not_banned から pin_to_ipfs（最大30秒の外部 I/O）
        // の間に BAN がコミットされても contents / signatures を登録しない。
        // write_lock を保持した tx 内で auth_verify と同一述語で再読し、有効 BAN なら
        // 403 で拒否する（tx は drop でロールバック）。ピン留め済みの失敗なので
        // 補償は呼び出し側の compensate_unpin が必ず通す。
        let mut ban_rows = tx
            .query(
                "SELECT 1 FROM users
                 WHERE user_hash = ?
                   AND is_banned = TRUE
                   AND (ban_until IS NULL OR ban_until > datetime('now'))",
                [owner_hash.clone()],
            )
            .await?;
        if ban_rows.next().await?.is_some() {
            drop(ban_rows);
            return Err(AppError::Forbidden("User is banned".to_string()));
        }
        drop(ban_rows);

        // The same bytes resolve to the same CID and contents is keyed by CID,
        // so a re-upload would otherwise surface as a primary-key 500.
        let mut existing = tx
            .query("SELECT 1 FROM contents WHERE cid = ?", [cid.clone()])
            .await?;
        let already_exists = existing.next().await?.is_some();
        drop(existing);
        if already_exists {
            return Err(AppError::ContentAlreadyExists);
        }

        tx.execute(
            "INSERT INTO contents (cid, type, owner_hash, checksum, price, title, description, tags)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            (
                cid.clone(),
                content_kind.to_string(),
                owner_hash.clone(),
                checksum,
                price,
                title,
                description,
                stored_tags,
            ),
        )
        .await
        .map_err(|e| AppError::Internal(format!("DB Insert failed: {}", e)))?;

        tx.execute(
            "INSERT INTO signatures (target_id, signer_hash, signature_blob, algorithm) VALUES (?, ?, ?, ?)",
            (cid.clone(), owner_hash, signature.to_vec(), "JPKI-RSASSA-PKCS1-v1_5")
        ).await
            .map_err(|e| AppError::Internal(format!("Signature Insert failed: {}", e)))?;

        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;

        Ok(Json(cid.clone()))
    }
    .await;
    // 既存CIDによる「Content already exists」は新規ピンを作っていないため、
    // 補償 unpin を走らせると登録済みの正当なピンまで解除してしまう。
    // この場合のみ補償をスキップする（値・CID はログへ出さない）。
    let skip_compensation = matches!(&result, Err(AppError::ContentAlreadyExists));
    if result.is_err() && !skip_compensation {
        compensate_unpin(&state, &cid).await;
    }
    result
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

// ---- R5-09: 透明性ダッシュボード（運用者限定の認証内集計） ----
//
// プライバシー設計: DB からは集計済みのカラム（月 / ステータス / アクション /
// 件数 / 定足数フラグ）だけを読み、CID・reason・user_hash は一切 SELECT しない。
// レスポンス型も同じホワイトリストで、移送可能なフィールドを型レベルで固定する。

/// `content_audit_log` の集計行（新ステータス・月・件数のみ）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModAuditCountRow {
    /// UTC の `YYYY-MM`（`substr(created_at, 1, 7)`）。
    pub month: String,
    /// `content_audit_log.new_status` のホワイトリスト値。
    pub new_status: String,
    pub count: i64,
}

/// `governance_audit_log` の集計行（アクション・月・件数のみ）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModGovernanceCountRow {
    /// UTC の `YYYY-MM`（`substr(created_at, 1, 7)`）。
    pub month: String,
    /// `governance_audit_log.action` のホワイトリスト値。
    pub action: String,
    pub count: i64,
}

/// 確定通報の集計行（月・定足数未達フラグ・件数のみ）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModConclusionCountRow {
    /// UTC の `YYYY-MM`（`substr(concluded_at, 1, 7)`）。
    pub month: String,
    /// 投票数が定足数（3）未達で棄却された確定かどうか。
    pub quorum_not_met: bool,
    pub count: i64,
}

/// 全体集計。 snake_case のフィールド名がそのまま JSON キーになる。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModStatsTotals {
    pub reports: i64,
    pub concluded: i64,
    pub approved: i64,
    pub rejected: i64,
    pub quorum_not_met: i64,
    pub bans: i64,
    pub unbans: i64,
    pub unpins: i64,
}

/// 月次集計。 `quorum_not_met` は共通インターフェース上 totals のみに存在する。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModStatsMonthly {
    pub month: String,
    pub reports: i64,
    pub concluded: i64,
    pub approved: i64,
    pub rejected: i64,
    pub bans: i64,
    pub unbans: i64,
    pub unpins: i64,
}

/// `GET /mod/stats` のレスポンス。機微情報（CID / reason / user_hash）は型に存在しない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModStatsResponse {
    /// RFC 3339（UTC）。
    pub generated_at: String,
    pub totals: ModStatsTotals,
    pub monthly: Vec<ModStatsMonthly>,
}

/// `GET /mod/stats/public` の全体集計（ADR-0008 の公開ホワイトリスト）。
///
/// `bans` / `unbans` / `unpins` は公開しないため型に存在しない。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicModStatsTotals {
    pub reports: i64,
    pub concluded: i64,
    pub approved: i64,
    pub rejected: i64,
    pub quorum_not_met: i64,
}

/// `GET /mod/stats/public` の月次集計。`quorum_not_met` は totals のみに存在する。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicModStatsMonthly {
    pub month: String,
    pub reports: i64,
    pub concluded: i64,
    pub approved: i64,
    pub rejected: i64,
}

/// `GET /mod/stats/public` のレスポンス。機微情報（CID / reason / user_hash）は
/// 型に存在しない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicModStatsResponse {
    /// RFC 3339（UTC）。集計元から引き継ぐ。
    pub generated_at: String,
    /// ADR-0013 P4: 鮮度判定の基準となるサーバー現在時刻（RFC 3339 UTC）。
    /// 旧サーバー互換のため欠落時は既定値を許容する（クライアントは generated_at へ倒す）。
    #[serde(default)]
    pub server_now: String,
    pub totals: PublicModStatsTotals,
    pub monthly: Vec<PublicModStatsMonthly>,
}

/// 月次エントリを取得（または既定値で作成）する。
fn mod_stats_month<'a>(
    monthly: &'a mut BTreeMap<String, ModStatsMonthly>,
    month: &str,
) -> &'a mut ModStatsMonthly {
    monthly
        .entry(month.to_string())
        .or_insert_with(|| ModStatsMonthly {
            month: month.to_string(),
            ..Default::default()
        })
}

/// DB 依存を持たない集計ロジック。
///
/// - `new_status` / `action` はホワイトリスト方式で、未知の値は無視する。
/// - 定足数未達の確定は ADR-0004 により `new_status='Approved'` として監査に残る。
///   そのため `approved` から差し引き、`quorum_not_met` として別枠で計上する
///   （同数は `Rejected` なので `rejected` にそのまま計上される）。
/// - 月は入力行の `YYYY-MM` をそのまま使い、UTC 境界の再解釈は行わない。
/// - 月次は月の昇順で返す。
pub fn build_mod_stats(
    generated_at: &str,
    audits: &[ModAuditCountRow],
    governance: &[ModGovernanceCountRow],
    conclusions: &[ModConclusionCountRow],
) -> ModStatsResponse {
    let mut totals = ModStatsTotals::default();
    let mut monthly: BTreeMap<String, ModStatsMonthly> = BTreeMap::new();

    for row in audits {
        let count = row.count.max(0);
        match row.new_status.as_str() {
            "Reported" => {
                totals.reports += count;
                mod_stats_month(&mut monthly, &row.month).reports += count;
            }
            "Approved" => {
                totals.approved += count;
                mod_stats_month(&mut monthly, &row.month).approved += count;
            }
            "Rejected" => {
                totals.rejected += count;
                mod_stats_month(&mut monthly, &row.month).rejected += count;
            }
            _ => {}
        }
    }

    for row in governance {
        let count = row.count.max(0);
        match row.action.as_str() {
            "BAN" => {
                totals.bans += count;
                mod_stats_month(&mut monthly, &row.month).bans += count;
            }
            "UNBAN" => {
                totals.unbans += count;
                mod_stats_month(&mut monthly, &row.month).unbans += count;
            }
            "UNPIN" => {
                totals.unpins += count;
                mod_stats_month(&mut monthly, &row.month).unpins += count;
            }
            _ => {}
        }
    }

    for row in conclusions {
        let count = row.count.max(0);
        totals.concluded += count;
        mod_stats_month(&mut monthly, &row.month).concluded += count;
        if row.quorum_not_met {
            totals.quorum_not_met += count;
            totals.approved = totals.approved.saturating_sub(count);
            let entry = mod_stats_month(&mut monthly, &row.month);
            entry.approved = entry.approved.saturating_sub(count);
        }
    }

    ModStatsResponse {
        generated_at: generated_at.to_string(),
        totals,
        monthly: monthly.into_values().collect(),
    }
}

/// 運用者向け集計を ADR-0008 の公開ホワイトリストへ縮約する純粋関数。
///
/// 集計ロジックは `build_mod_stats` を再利用し、ここではフィールドの取捨選択だけを行う。
/// `generated_at` は元の値をそのまま引き継ぐ。
pub fn build_public_mod_stats(source: &ModStatsResponse) -> PublicModStatsResponse {
    PublicModStatsResponse {
        generated_at: source.generated_at.clone(),
        server_now: chrono::Utc::now().to_rfc3339(),
        totals: PublicModStatsTotals {
            reports: source.totals.reports,
            concluded: source.totals.concluded,
            approved: source.totals.approved,
            rejected: source.totals.rejected,
            quorum_not_met: source.totals.quorum_not_met,
        },
        monthly: source
            .monthly
            .iter()
            .map(|month| PublicModStatsMonthly {
                month: month.month.clone(),
                reports: month.reports,
                concluded: month.concluded,
                approved: month.approved,
                rejected: month.rejected,
            })
            .collect(),
    }
}

/// `content_audit_log` から集計行だけを読み出す（CID / reason / changed_by は SELECT しない）。
async fn load_mod_audit_counts(db: &Connection) -> Result<Vec<ModAuditCountRow>, AppError> {
    let mut rows = db
        .query(
            "SELECT substr(created_at, 1, 7) AS month, new_status, COUNT(*) AS cnt
             FROM content_audit_log
             GROUP BY month, new_status",
            (),
        )
        .await?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().await? {
        result.push(ModAuditCountRow {
            month: row.get(0)?,
            new_status: row.get(1)?,
            count: row.get(2)?,
        });
    }
    Ok(result)
}

/// `governance_audit_log` から集計行だけを読み出す（target / actor_hash / reason は SELECT しない）。
async fn load_mod_governance_counts(
    db: &Connection,
) -> Result<Vec<ModGovernanceCountRow>, AppError> {
    let mut rows = db
        .query(
            "SELECT substr(created_at, 1, 7) AS month, action, COUNT(*) AS cnt
             FROM governance_audit_log
             GROUP BY month, action",
            (),
        )
        .await?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().await? {
        result.push(ModGovernanceCountRow {
            month: row.get(0)?,
            action: row.get(1)?,
            count: row.get(2)?,
        });
    }
    Ok(result)
}

/// 確定通報を月・定足数未達フラグ別に集計する。
/// reason / target_cid / voter_hash は SELECT せず、投票数（COUNT）だけを使う。
/// 定足数判定は `process_report_conclusion` と同じく BAN 中投票者の票を除外する。
async fn load_mod_conclusion_counts(
    db: &Connection,
) -> Result<Vec<ModConclusionCountRow>, AppError> {
    let mut rows = db
        .query(
            &format!(
                "SELECT substr(r.concluded_at, 1, 7) AS month,
                        CASE WHEN COALESCE(vc.vote_count, 0) < ? THEN 1 ELSE 0 END AS quorum_not_met,
                        COUNT(*) AS cnt
                 FROM reports r
                 LEFT JOIN (
                     SELECT v.report_id, COUNT(*) AS vote_count
                     FROM votes v
                     LEFT JOIN users u ON u.user_hash = v.voter_hash
                     WHERE {VOTE_NOT_FROM_BANNED_VOTER_SQL}
                     GROUP BY v.report_id
                 ) vc ON vc.report_id = r.report_id
                 WHERE r.concluded_at IS NOT NULL
                 GROUP BY month, quorum_not_met"
            ),
            [QUORUM_VOTES],
        )
        .await?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().await? {
        let quorum_not_met: i64 = row.get(1)?;
        result.push(ModConclusionCountRow {
            month: row.get(0)?,
            quorum_not_met: quorum_not_met != 0,
            count: row.get(2)?,
        });
    }
    Ok(result)
}

/// R5-09: 透明性ダッシュボードの集計値を返す（公開 API ではない）。
/// 認証済みかつ設定済みの運用者だけが参照でき、未設定・未登録・BAN 済みは 403 とする。
pub async fn mod_stats(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
) -> Result<Json<ModStatsResponse>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;

    // 3 表の読み取りを単一の BEGIN DEFERRED スナップショットで包む
    // （R5-04 / me_export と同じ形）。読取プール接続で開始するため
    // 書き込みトランザクションの write_lock を占有しない。
    let tx = begin_read_tx(&state).await?;

    let audits = load_mod_audit_counts(&tx).await?;
    let governance = load_mod_governance_counts(&tx).await?;
    let conclusions = load_mod_conclusion_counts(&tx).await?;

    tx.commit().await?;

    Ok(Json(build_mod_stats(
        &chrono::Utc::now().to_rfc3339(),
        &audits,
        &governance,
        &conclusions,
    )))
}

/// R2-PUBLISHED-SERVER: 認証済み利用者向けの公開集計（ADR-0008 段階2）。
///
/// `AuthClaims` のみで認証を要求し、`require_moderation_operator` は呼ばない。
/// 未認証は 401、認証済みは運用者登録の有無にかかわらず 200 を返す。
pub async fn public_mod_stats(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
) -> Result<Json<PublicModStatsResponse>, AppError> {
    // 認証（AuthClaims extractor）は BEGIN より前に解決済み。
    // 3 表の読み取りを単一の BEGIN DEFERRED スナップショットで包む
    // （R5-04 / me_export と同じ形）。読取プール接続で開始するため
    // 書き込みトランザクションの write_lock を占有しない。
    let tx = begin_read_tx(&state).await?;

    let audits = load_mod_audit_counts(&tx).await?;
    let governance = load_mod_governance_counts(&tx).await?;
    let conclusions = load_mod_conclusion_counts(&tx).await?;

    tx.commit().await?;

    Ok(Json(build_public_mod_stats(&build_mod_stats(
        &chrono::Utc::now().to_rfc3339(),
        &audits,
        &governance,
        &conclusions,
    ))))
}

/// `TZ` を `common::env::read_env` で読む単一情報源。
///
/// 未設定・非 UTF-8 はともに `None` を返し、既存どおり UTC の日付へフォールバックする。
/// 非 UTF-8 の生バイトは保持せず、doctor が `classify(lookup("TZ"))` の
/// `EnvValue::NonUtf8` を固定文言の警告へ変換する（判定は本関数の `None` と一致）。
/// `run()` の年齢境界判定と `validate_age` はこの関数経由で同じ判定を共有する。
pub fn configured_tz() -> Option<String> {
    match common::env::read_env("TZ") {
        common::env::EnvValue::Utf8(value) => Some(value),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
    }
}

/// `TZ` から実効 UTC オフセット（時間）を求める単一情報源。
///
/// 外部依存（chrono-tz）を追加せず、`Asia/Tokyo`（前後の空白は除去・大小文字無視）と
/// `Etc/GMT±N` のみを受理する。POSIX の `Etc/GMT` は符号が直観と逆で、
/// `Etc/GMT-9` が UTC+9（JST）を表す。数値は parse 後に符号を反転し、
/// `chrono::FixedOffset` が構築できない範囲（絶対値 24 時間以上）や未対応名は `None`。
/// `run()` の年齢境界判定と doctor の設定診断が同じ関数を共有する。
pub fn policy_utc_offset_hours(tz: Option<&str>) -> Option<i32> {
    let tz = tz?.trim();
    if tz.eq_ignore_ascii_case("Asia/Tokyo") {
        // 日本に夏時間はなくオフセットが変化しないため固定値 +9 として扱う。
        return Some(9);
    }
    let hours = tz.strip_prefix("Etc/GMT")?.parse::<i32>().ok()?;
    // POSIX 規約: Etc/GMT-N = UTC+N, Etc/GMT+N = UTC-N。
    let offset = hours.checked_neg()?;
    // 範囲外（Etc/GMT±25 等）は FixedOffset が構築できないため None とする。
    offset
        .checked_mul(3600)
        .and_then(chrono::FixedOffset::east_opt)?;
    Some(offset)
}

/// `TZ` が固定オフセット形式のときに使うオフセットを `FixedOffset` へ変換する。
///
/// 判定は `policy_utc_offset_hours` に一本化し、ここは変換だけを行う。
pub fn policy_fixed_offset(tz: Option<&str>) -> Option<chrono::FixedOffset> {
    let hours = policy_utc_offset_hours(tz)?;
    // 共有関数が east_opt で範囲検証済みのため必ず Some。
    chrono::FixedOffset::east_opt(hours * 3600)
}

/// 年齢判定の基準日（ローカル TZ での「今日」）を求める純粋関数。
///
/// TZ オフセットの判定は `policy_utc_offset_hours` に一本化し、doctor も同じ関数を共有する。
/// 既知の固定オフセットが解決できない場合は現在どおり UTC の日付を返す
/// （未対応 TZ で年齢境界を意図せず早めない fail-safe な既定）。
pub fn today_for_policy(now: chrono::DateTime<chrono::Utc>, tz: Option<&str>) -> chrono::NaiveDate {
    match policy_fixed_offset(tz) {
        Some(offset) => now.with_timezone(&offset).date_naive(),
        None => now.date_naive(),
    }
}

fn age_validation_error_to_app_error(e: common::age::AgeValidationError) -> AppError {
    match e {
        common::age::AgeValidationError::UnderAge {
            country,
            age,
            threshold,
        } => AppError::Forbidden(format!(
            "Age verification failed for {country}: age {age}, required {threshold}"
        )),
        common::age::AgeValidationError::InvalidBirthDate(msg) => {
            AppError::BadRequest(format!("Invalid birth_date: {msg}"))
        }
        common::age::AgeValidationError::ConfigurationRequired => AppError::Forbidden(
            "Age policy requires explicit operator configuration".to_string(),
        ),
        common::age::AgeValidationError::TrustedAttributeRequired => AppError::Forbidden(
            "Trusted age attribute verification is required by policy, but no verified attribute input is available"
                .to_string(),
        ),
    }
}

/// 設定由来の年齢ゲート（require_explicit_configuration / enforcement_mode）だけを判定する。
///
/// OIDC の callback / refresh は実際の生年月日を保持しないため、ここでは
/// `is_age_allowed_with_policy` を「有効な大人の生年月日」で呼び出して設定エラー
/// のみを取り出し、年齢数値の判定は `/auth/verify` の `validate_age` に委ねる。
/// `is_age_allowed_with_policy` は設定チェックを最初に行うため、設定エラーの
/// 検出は生年月日の内容に依存しない。すべてのセッション発行経路がこの
/// 共通ゲートを通ることで、fail-closed 設定のバイパスを防ぐ。
pub(crate) fn ensure_age_policy_configured(
    policy: &common::age::AgePolicy,
) -> Result<(), AppError> {
    const CONFIG_PROBE_BIRTH_DATE: &str = "1900-01-01";
    const CONFIG_PROBE_TODAY: chrono::NaiveDate =
        chrono::NaiveDate::from_ymd_opt(2000, 1, 1).expect("valid probe date");

    match common::age::is_age_allowed_with_policy(
        policy,
        CONFIG_PROBE_BIRTH_DATE,
        "JP",
        CONFIG_PROBE_TODAY,
    ) {
        Err(
            e @ (common::age::AgeValidationError::ConfigurationRequired
            | common::age::AgeValidationError::TrustedAttributeRequired),
        ) => Err(age_validation_error_to_app_error(e)),
        // Ok / UnderAge / InvalidBirthDate: 設定ゲートは通過している。
        _ => Ok(()),
    }
}

/// 基準時刻と TZ を明示した年齢検証（テストと `validate_age` の共通実装）。
pub(crate) fn validate_age_at(
    policy: &common::age::AgePolicy,
    birth_date: &str,
    country_code: &str,
    now: chrono::DateTime<chrono::Utc>,
    tz: Option<&str>,
) -> Result<(), AppError> {
    let today = today_for_policy(now, tz);
    common::age::is_age_allowed_with_policy(policy, birth_date, country_code, today)
        .map_err(age_validation_error_to_app_error)
}

pub fn validate_age(
    policy: &common::age::AgePolicy,
    birth_date: &str,
    country_code: &str,
) -> Result<(), AppError> {
    let tz = configured_tz();
    validate_age_at(
        policy,
        birth_date,
        country_code,
        chrono::Utc::now(),
        tz.as_deref(),
    )
}

/// INT-02: JPEG XL / Markdown のみ許可
pub fn validate_upload_content_type(content_type: Option<&str>) -> Result<&'static str, AppError> {
    let media_type = content_type
        .and_then(|value| value.split(';').next())
        .unwrap_or("")
        .trim();
    if media_type.eq_ignore_ascii_case("image/jxl") {
        return Ok("Illustration");
    }
    if media_type.eq_ignore_ascii_case("text/markdown") {
        return Ok("Novel");
    }
    Err(AppError::BadRequest(
        "Unsupported content type; use image/jxl or text/markdown".to_string(),
    ))
}

/// Checks that uploaded bytes match the allowed JPEG XL or UTF-8 Markdown format.
pub fn validate_upload_content(content_kind: &str, data: &[u8]) -> Result<(), AppError> {
    match content_kind {
        "Illustration"
            if data.starts_with(&[0xFF, 0x0A]) || data.starts_with(b"\0\0\0\x0CJXL \r\n\x87\n") =>
        {
            Ok(())
        }
        "Illustration" => Err(AppError::BadRequest(
            "Invalid JPEG XL codestream signature".to_string(),
        )),
        "Novel" if std::str::from_utf8(data).is_ok() => Ok(()),
        "Novel" => Err(AppError::BadRequest(
            "Markdown content must be UTF-8".to_string(),
        )),
        _ => Err(AppError::BadRequest("Unsupported content kind".to_string())),
    }
}

/// 任意メタデータの上限。文字数ではなく UTF-8 バイト数で検査する。
pub const MAX_CONTENT_TITLE_BYTES: usize = 200;
pub const MAX_CONTENT_DESCRIPTION_BYTES: usize = 2000;
pub const MAX_CONTENT_TAGS: usize = 10;
pub const MAX_CONTENT_TAG_BYTES: usize = 50;

/// カンマ区切りの `tags` フィールドを分割する。空要素は捨て、前後の空白を除去する。
/// クライアントが空文字を送った場合は空ベクトルになる。
pub fn parse_tags_field(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// title / description / tags の長さ・個数を検証する。超過は 400。
pub fn validate_content_metadata(
    title: &str,
    description: &str,
    tags: &[String],
) -> Result<(), AppError> {
    if title.len() > MAX_CONTENT_TITLE_BYTES {
        return Err(AppError::BadRequest(format!(
            "title must not exceed {MAX_CONTENT_TITLE_BYTES} bytes"
        )));
    }
    if description.len() > MAX_CONTENT_DESCRIPTION_BYTES {
        return Err(AppError::BadRequest(format!(
            "description must not exceed {MAX_CONTENT_DESCRIPTION_BYTES} bytes"
        )));
    }
    if tags.len() > MAX_CONTENT_TAGS {
        return Err(AppError::BadRequest(format!(
            "tags must not contain more than {MAX_CONTENT_TAGS} items"
        )));
    }
    if tags.iter().any(|tag| tag.len() > MAX_CONTENT_TAG_BYTES) {
        return Err(AppError::BadRequest(format!(
            "each tag must not exceed {MAX_CONTENT_TAG_BYTES} bytes"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod fuzz_test;
#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests;

#[cfg(test)]
mod pinata_response_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_one_shot_http(raw_response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(&raw_response).await;
                let _ = stream.shutdown().await;
            }
        });
        format!("http://{addr}/pin")
    }

    #[tokio::test]
    async fn read_pinata_json_bounded_accepts_valid_json_within_limit() {
        let body = r#"{"IpfsHash":"QmTestHash123"}"#;
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let url = spawn_one_shot_http(raw.into_bytes()).await;
        let client = build_http_client(Duration::from_secs(5)).expect("http client");
        let response = client.get(url).send().await.expect("send request");
        let json = read_pinata_json_bounded(response, body.len())
            .await
            .expect("exact-limit JSON should succeed");
        assert_eq!(json["IpfsHash"], "QmTestHash123");
    }

    #[tokio::test]
    async fn read_pinata_json_bounded_rejects_oversized_content_length() {
        let body = format!(r#"{{"IpfsHash":"{}"}}"#, "a".repeat(128));
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let url = spawn_one_shot_http(raw.into_bytes()).await;
        let client = build_http_client(Duration::from_secs(5)).expect("http client");
        let response = client.get(url).send().await.expect("send request");
        let err = read_pinata_json_bounded(response, 64)
            .await
            .expect_err("oversized Content-Length should be rejected");
        assert_eq!(err, "response exceeds size limit");
    }

    #[tokio::test]
    async fn read_pinata_json_bounded_rejects_oversized_chunked_body() {
        let payload = format!(r#"{{"IpfsHash":"{}"}}"#, "b".repeat(128));
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            payload.len(),
            payload
        );
        let url = spawn_one_shot_http(raw.into_bytes()).await;
        let client = build_http_client(Duration::from_secs(5)).expect("http client");
        let response = client.get(url).send().await.expect("send request");
        let err = read_pinata_json_bounded(response, 64)
            .await
            .expect_err("oversized chunked body should be rejected");
        assert_eq!(err, "response exceeds size limit");
    }
}
