use axum::{
    Json, Router,
    extract::{MatchedPath, State},
    http::{StatusCode, header},
    middleware::from_fn,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tower_http::{cors::CorsLayer, timeout::TimeoutLayer, trace::TraceLayer};
use tracing::warn;

use crate::*;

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
