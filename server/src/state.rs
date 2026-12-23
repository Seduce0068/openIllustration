use axum::http::HeaderValue;
use libsql::Connection;
use reqwest::Client;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::*;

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
    /// JPKI ルート CA（信頼アンカー）。起動時に `JPKI_TRUST_ANCHOR` から解決する。
    /// `None` の場合、実証明書経路は証明書を受理しない（fail-closed）。
    pub jpki_trust_anchor: Option<Arc<jpki::TrustAnchor>>,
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

pub(crate) struct ReadDbPoolInner {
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
    pub(crate) fn shares_write_connection(&self) -> bool {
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
