use axum::{
    Json,
    extract::{ConnectInfo, MatchedPath, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::Span;
use uuid::Uuid;

use crate::*;

/// `/metrics/client-events` が受け付けるリクエストボディの上限（1 KiB）。
pub(crate) const MAX_CLIENT_EVENT_BODY_BYTES: usize = 1024;

/// `Content-Length` が上限を超えるリクエストを拒否する。
/// 通常エンドポイントの本文上限（10 MiB）。ヘッダ検査と DefaultBodyLimit の
/// 単一情報源とし、片方だけの変更で境界がずれることを防ぐ。
pub(crate) const MAX_BODY_BYTES: u64 = 10 * 1024 * 1024;

/// axum の Multipart extractor はストリームを先に解析し 400 を返すため、
/// その前にヘッダーで拒否して適切なステータスを返す（多層防御の1段目）。
/// `/metrics/client-events` は 1 KiB 上限で、他エンドポイントより厳しい 400 を返す。
pub(crate) async fn reject_oversized_body(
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
pub(crate) fn rate_limit_key(peer: std::net::IpAddr, request: &axum::extract::Request) -> String {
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
pub(crate) fn rate_limit_key_for_ip(ip: std::net::IpAddr) -> String {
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
pub(crate) fn rate_limit_key_cap_exceeded(limit: &RateLimitState, metrics: &Metrics) -> bool {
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
pub(crate) fn is_external_fetch_request(method: &axum::http::Method, path: &str) -> bool {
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
pub(crate) fn concurrency_semaphore<'a>(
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
pub(crate) async fn rate_limit_middleware(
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
pub(crate) async fn security_headers(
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
    pub(crate) static REQUEST_ID: Uuid;
}

/// 相関 ID のレスポンスヘッダ名（大小文字を問わず比較される）。
pub(crate) const REQUEST_ID_HEADER: &str = "x-request-id";

/// 全レスポンスへ `x-request-id` を付与し、機微値を含まないアクセスログを JSON で出力する。
///
/// ログ項目は method / （テンプレート化した）path / status / duration_ms / request_id に限定し、
/// 生クエリ・生 CID・トークンは一切記録しない。`observe_metrics` の内側・CorsLayer の
/// 外側に置くため、プリフライトや内側ミドルウェアの短絡レスポンスにもヘッダが付く。
pub(crate) async fn request_id_and_access_log(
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
pub(crate) fn record_response_status(
    response: &axum::response::Response,
    _latency: Duration,
    span: &Span,
) {
    span.record("status", u64::from(response.status().as_u16()));
}

/// リクエスト数と 4xx/5xx 応答数を記録するミドルウェア。
/// Router の最も外側に積むことで、CorsLayer が短絡する OPTIONS 204 や
/// 内側のミドルウェアが返す 429 / 403 / 413 も取りこぼさず計上する。
pub(crate) async fn observe_metrics(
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
pub(crate) struct ClientEventPayload {
    event: String,
    #[serde(default = "default_client_event_count")]
    count: u32,
}

pub(crate) fn default_client_event_count() -> u32 {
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
