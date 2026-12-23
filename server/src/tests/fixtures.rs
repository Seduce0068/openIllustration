use super::*;

// ---- レート制限キーが XFF 解決 IP と一致することの検証 ----
// TRUSTED_PROXY_CIDRS は OnceLock なのでテストでは環境変数を触らず、
// network の実処理へ明示的な信頼範囲を渡すラッパーを使う。

pub(super) const RATE_LIMIT_PROXY: IpAddr =
    IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1));

pub(super) const RATE_LIMIT_UNTRUSTED_PEER: IpAddr =
    IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 9));

/// テスト用: 指定プロキシを信頼する network ミドルウェア。
pub(super) async fn trusted_network_middleware(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    crate::network::resolve_client_ip_and_run(
        &[RATE_LIMIT_PROXY.to_string()],
        ConnectInfo(peer),
        request,
        next,
    )
    .await
}

/// テスト用: 信頼プロキシなし（XFF を無視する）network ミドルウェア。
pub(super) async fn untrusted_network_middleware(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    crate::network::resolve_client_ip_and_run(&[], ConnectInfo(peer), request, next).await
}

/// ネットワーク判定だけを通す app（信頼プロキシあり）。
pub(super) fn trusted_network_app() -> Router {
    Router::new()
        .fallback(|| async { StatusCode::OK })
        .layer(axum::middleware::from_fn(trusted_network_middleware))
}

/// ネットワーク判定だけを通す app（信頼プロキシなし）。
pub(super) fn untrusted_network_app() -> Router {
    Router::new()
        .fallback(|| async { StatusCode::OK })
        .layer(axum::middleware::from_fn(untrusted_network_middleware))
}

pub(super) async fn rate_limit_test_state(per_minute: u32) -> Arc<AppState> {
    rate_limit_test_state_with_concurrency(per_minute, 16).await
}

/// 同時実行上限を明示してレート制限テスト用の状態を作る。
/// 従来ヘルパ互換として API / 外部取得の両プールを同値にする。
pub(super) async fn rate_limit_test_state_with_concurrency(
    per_minute: u32,
    concurrency: usize,
) -> Arc<AppState> {
    rate_limit_test_state_with_pools(per_minute, concurrency, concurrency).await
}

/// API 系と外部取得系の同時実行上限を別々に明示するテスト用状態。
pub(super) async fn rate_limit_test_state_with_pools(
    per_minute: u32,
    api_concurrency: usize,
    external_concurrency: usize,
) -> Arc<AppState> {
    use std::num::NonZeroU32;
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    Arc::new(AppState {
        read_db: crate::ReadDbPool::single_shared(db.clone()),
        db,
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
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: Some(Arc::new(crate::RateLimitState::new(
            governor::RateLimiter::keyed(governor::Quota::per_minute(
                NonZeroU32::new(per_minute).unwrap(),
            )),
            api_concurrency,
            external_concurrency,
        ))),
        pinata_jwt: None,
        allowed_origins: vec![],
    })
}

pub(super) async fn oidc_login(
    app: &Router,
    oidc: &crate::oidc::OidcState,
    mock: &MockOidcServer,
) -> serde_json::Value {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/auth/oidc/start")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    let nonce = oidc.pending_nonce(&auth_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(nonce);

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(format!(
                "/auth/oidc/callback?code=test-code&state={auth_state}"
            ))
            .header(header::COOKIE, format!("oidc_state={auth_state}"))
            .body(Body::empty())
            .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap()
}

/// OIDC ログインを行い、レスポンス本文とリフレッシュトークン Cookie を返す。
pub(super) async fn oidc_login_with_refresh(
    app: &Router,
    oidc: &crate::oidc::OidcState,
    mock: &MockOidcServer,
) -> (serde_json::Value, String) {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get("/auth/oidc/start")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    let nonce = oidc.pending_nonce(&auth_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(nonce);

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(format!(
                "/auth/oidc/callback?code=test-code&state={auth_state}"
            ))
            .header(header::COOKIE, format!("oidc_state={auth_state}"))
            .body(Body::empty())
            .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let refresh = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|part| part.trim().strip_prefix("refresh_token="))
        .unwrap_or_default()
        .to_string();
    assert!(!refresh.is_empty(), "refresh_token cookie must be set");
    let body =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    (body, refresh)
}

/// テスト用のローカル IPFS ゲートウェイ。
/// 外部ネットワークに依存せず、応答の状態・遅延・宣言長を制御できる。
pub(super) struct MockGateway {
    pub(super) template: String,
    pub(super) handle: tokio::task::JoinHandle<()>,
}

impl MockGateway {
    pub(super) async fn start(response: MockResponse) -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind mock gateway");
        let addr = listener.local_addr().expect("mock gateway address");
        let app = Router::new()
            .route("/{*path}", axum::routing::get(mock_gateway_handler))
            .with_state(Arc::new(response));
        let handle = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("mock gateway server");
        });
        Self {
            template: format!("http://{addr}/{{cid}}"),
            handle,
        }
    }
}

impl Drop for MockGateway {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Clone, Default)]
pub(super) struct MockResponse {
    pub(super) status: StatusCode,
    pub(super) body: Vec<u8>,
    pub(super) delay: Duration,
    /// 要求パスがこの CID と一致しない場合は 404 を返す。
    /// `{cid}` 置換の欠落をテストで検出するために使う。
    pub(super) expected_cid: Option<String>,
    /// Some の場合、実際のボディより大きな Content-Length を宣言して
    /// ストリーム途中の切断を再現する（CONTENT-02）。
    #[allow(dead_code)]
    pub(super) inflated_content_length: Option<u64>,
}

pub(super) async fn mock_gateway_handler(
    axum::extract::State(response): axum::extract::State<Arc<MockResponse>>,
    Path(path): Path<String>,
) -> Response {
    if let Some(expected) = &response.expected_cid
        && path.trim_start_matches('/') != expected
    {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .expect("mock not found response");
    }
    if !response.delay.is_zero() {
        tokio::time::sleep(response.delay).await;
    }
    let mut builder = Response::builder().status(response.status);
    if let Some(length) = response.inflated_content_length {
        builder = builder.header(header::CONTENT_LENGTH, length.to_string());
    }
    builder
        .body(Body::from(response.body.clone()))
        .expect("mock response")
}

/// SSRF 検証用のローカルシナリオ。
/// ゲートウェイは 302 + `Location: <リダイレクト先>` を返し、リダイレクト先は
/// 内部サービス（例: 169.254.169.254）に見立てたローカルサーバー。
/// `target_hits` でリダイレクトを追従したかどうかを観測する。
pub(super) struct RedirectScenario {
    pub(super) gateway_template: String,
    pub(super) target_hits: Arc<AtomicUsize>,
    pub(super) _gateway_handle: tokio::task::JoinHandle<()>,
    pub(super) _target_handle: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
pub(super) struct RedirectTargetState {
    pub(super) hits: Arc<AtomicUsize>,
    pub(super) body: Vec<u8>,
}

impl RedirectScenario {
    /// `target_body` はリダイレクト先が返す本文。CID の checksum と一致させれば、
    /// リダイレクトを追従した場合にだけ検証成功（200）になる。
    pub(super) async fn start(target_body: Vec<u8>) -> Self {
        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_state = RedirectTargetState {
            hits: Arc::clone(&target_hits),
            body: target_body,
        };
        let target_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind redirect target");
        let target_addr = target_listener
            .local_addr()
            .expect("redirect target address");
        let target_app = Router::new()
            .route("/secret", axum::routing::get(redirect_target_handler))
            .with_state(target_state);
        let target_handle = tokio::spawn(async move {
            axum::serve(target_listener, target_app)
                .await
                .expect("redirect target server");
        });

        let location = Arc::new(format!("http://{target_addr}/secret"));
        let gateway_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind redirect gateway");
        let gateway_addr = gateway_listener
            .local_addr()
            .expect("redirect gateway address");
        let gateway_app = Router::new()
            .route("/{*path}", axum::routing::get(redirect_gateway_handler))
            .with_state(location);
        let gateway_handle = tokio::spawn(async move {
            axum::serve(gateway_listener, gateway_app)
                .await
                .expect("redirect gateway server");
        });

        Self {
            gateway_template: format!("http://{gateway_addr}/{{cid}}"),
            target_hits,
            _gateway_handle: gateway_handle,
            _target_handle: target_handle,
        }
    }
}

impl Drop for RedirectScenario {
    fn drop(&mut self) {
        self._gateway_handle.abort();
        self._target_handle.abort();
    }
}

pub(super) async fn redirect_gateway_handler(
    axum::extract::State(location): axum::extract::State<Arc<String>>,
) -> Response {
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location.as_str())
        .body(Body::empty())
        .expect("redirect response")
}

pub(super) async fn redirect_target_handler(
    axum::extract::State(state): axum::extract::State<RedirectTargetState>,
) -> Response {
    state.hits.fetch_add(1, Ordering::SeqCst);
    Response::builder()
        .status(StatusCode::OK)
        .body(Body::from(state.body.clone()))
        .expect("redirect target response")
}

pub(super) fn verify_body(birth_date: &str, country: &str) -> String {
    serde_json::to_string(&VerifyRequest {
        presentation_token: "mock_token".to_string(),
        nonce: Some(crate::issue_mock_nonce_for_test()),
        public_key_der: None,
        birth_date: Some(birth_date.to_string()),
        country_code: Some(country.to_string()),
        proof_of_possession: None,
        verified_claims: None,
    })
    .unwrap()
}

pub(super) fn with_peer(req: Request<Body>, ip: IpAddr) -> Request<Body> {
    let mut req = req;
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(ip, 3000)));
    req
}

pub(super) fn multipart_upload_request(
    token: &str,
    boundary: &str,
    body: Vec<u8>,
) -> Request<Body> {
    Request::post("/content/upload")
        .header("authorization", format!("Bearer {token}"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap()
}

/// `/content/upload` の multipart 本文を組み立てる。
/// `price` 以外は常に正常値にし、400 の原因を価格検証へ限定できるようにする。
/// 署名は全ゼロ（`ALLOW_MOCK_AUTH` のモック署名）を使う。
pub(super) fn multipart_upload_body(
    boundary: &str,
    file_bytes: &[u8],
    price: Option<&str>,
) -> Vec<u8> {
    multipart_upload_body_as(boundary, "upload.jxl", "image/jxl", file_bytes, price)
}

/// 許可外 MIME の検証用に、宣言するファイル名と Content-Type を指定する。
pub(super) fn multipart_upload_body_as(
    boundary: &str,
    filename: &str,
    content_type: &str,
    file_bytes: &[u8],
    price: Option<&str>,
) -> Vec<u8> {
    multipart_upload_body_full(
        boundary,
        filename,
        content_type,
        file_bytes,
        price,
        "test_user",
        &[0u8; 256],
    )
}

/// multipart の全フィールドを指定して本文を組み立てる。
/// 署名検証を無効化した状態でゼロ署名・未知ユーザーを再現するために使う。
#[allow(clippy::too_many_arguments)]
pub(super) fn multipart_upload_body_full(
    boundary: &str,
    filename: &str,
    content_type: &str,
    file_bytes: &[u8],
    price: Option<&str>,
    owner_hash: &str,
    signature: &[u8],
) -> Vec<u8> {
    let mut body = Vec::new();
    if let Some(price) = price {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"price\"\r\n\r\n{price}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(
        format!(
            "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"owner_hash\"\r\n\r\n{owner_hash}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"signature\"\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(signature);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// アップロード1回分の応答（状態コードと本文）を返す。
pub(super) async fn send_upload(
    app: &Router,
    token: &str,
    boundary: &str,
    body: Vec<u8>,
) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(with_peer(
            multipart_upload_request(token, boundary, body),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// 全レスポンスに必須のセキュリティヘッダが付いていることを検証する。
pub(super) fn assert_security_headers(response: &Response) {
    assert_eq!(response.headers()["X-Content-Type-Options"], "nosniff");
    assert_eq!(response.headers()["X-Frame-Options"], "DENY");
    assert_eq!(
        response.headers()["Content-Security-Policy"],
        "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    // R2-SERVER: 機微 API のレスポンスは保存しない（/health /ready /metrics は別途除外）。
    assert_eq!(
        response.headers()["cache-control"],
        "no-store",
        "sensitive API response must not be cached"
    );
}

/// 陪審員としてユーザーを登録し、投票署名用のRSA秘密鍵を返す
pub(super) async fn insert_juror(db: &libsql::Connection) -> (String, PrivateKey) {
    let mut rng = TestRng::new();
    let private_key = PrivateKey::new(&mut rng, 2048).unwrap();
    let public_der = private_key
        .to_public_key()
        .to_public_key_der()
        .unwrap()
        .to_vec();
    let juror_hash = sha256_hex(&public_der);
    db.execute(
        "INSERT INTO users (user_hash, public_key_der) VALUES (?, ?)",
        (juror_hash.clone(), public_der),
    )
    .await
    .unwrap();
    (juror_hash, private_key)
}

/// 投票期限を過ぎた状態にする（ADR-0004 の期限ベース確定を test で再現）
pub(super) async fn expire_report(db: &libsql::Connection, report_id: i64) {
    db.execute(
        "UPDATE reports SET deadline_at = datetime('now', '-1 day') WHERE report_id = ?",
        [report_id],
    )
    .await
    .unwrap();
}

/// 期限を過ぎた通報を確定処理へ流す（本番では finalize エンドポイント/スケジューラが担う）
pub(super) async fn force_conclude(db: &libsql::Connection, report_id: i64) {
    expire_report(db, report_id).await;
    let tx = db.transaction().await.unwrap();
    process_report_conclusion(&tx, report_id).await.unwrap();
    tx.commit().await.unwrap();
}

/// 与えられた署名対象メッセージを RSA 秘密鍵で署名するテストヘルパー。
pub(super) fn sign_vote_message(message: &str, private_key: &PrivateKey) -> Vec<u8> {
    use rsa::pkcs1v15::SigningKey;
    use rsa::signature::{SignatureEncoding, Signer};

    let signing_key = SigningKey::<Sha256>::new(private_key.clone());
    signing_key.sign(message.as_bytes()).to_vec()
}

/// 任意の署名バイト列で投票リクエストを送信し、ステータスコードを返す。
/// 署名対象メッセージを差し替える再生テストから使う。
pub(super) async fn send_vote_with_signature(
    app: &Router,
    report_id: i64,
    result: &str,
    juror_hash: &str,
    signature: Vec<u8>,
) -> StatusCode {
    let vote_body = json!({
        "report_id": report_id,
        "juror_hash": juror_hash,
        "result": result,
        "signature": signature
    });

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/mod/vote")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, juror_hash).await
                    ),
                )
                .body(Body::from(vote_body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    response.status()
}

/// v2 メッセージに正しく署名した投票リクエストを送信する。
pub(super) async fn send_signed_vote(
    app: &Router,
    report_id: i64,
    result: &str,
    juror_hash: &str,
    private_key: &PrivateKey,
) -> StatusCode {
    let message = crate::moderation_vote_message_v2(report_id, result, juror_hash);
    let signature = sign_vote_message(&message, private_key);
    send_vote_with_signature(app, report_id, result, juror_hash, signature).await
}

/// テスト用に支払い注文を作成し、order_id と amount_wei を返す
pub(super) async fn create_payment_order(
    app: &Router,
    token: &str,
    wallet: &str,
    chain_id: i64,
    amount_jpy: u64,
) -> (String, String) {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/payments/orders")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "chain_id": chain_id,
                        "wallet_address": wallet,
                        "cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z",
                        "amount_jpy": amount_jpy,
                    })
                    .to_string(),
                ))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "order creation must succeed"
    );
    let created: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    (
        created["order_id"].as_str().unwrap().to_string(),
        created["amount_wei"].as_str().unwrap().to_string(),
    )
}

/// テスト用にウォレット所有証明を記録する（verify の必須条件）。
#[allow(clippy::too_many_arguments)]
pub(super) async fn bind_payment_order(
    app: &Router,
    token: &str,
    order_id: &str,
    wallet_key: &SigningKey,
    chain_id: i64,
    recipient_address: &str,
    amount_jpy: u64,
) {
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let message = crate::payments::wallet_bind_message_v2(
        order_id,
        chain_id,
        &wallet,
        recipient_address,
        amount_jpy,
    );
    let mut hasher = Keccak256::new();
    hasher.update(format!("\x19Ethereum Signed Message:\n{}", message.len()).as_bytes());
    hasher.update(message.as_bytes());
    let digest = hasher.finalize();
    let (signature, recovery_id) = wallet_key.sign_prehash_recoverable(&digest);
    let mut sig_bytes = signature.to_bytes().to_vec();
    sig_bytes.push(recovery_id.to_byte());
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post(format!("/payments/orders/{order_id}/bind"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "signature": format!("0x{}", hex::encode(sig_bytes)) }).to_string(),
                ))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "binding must succeed");
}

/// 支払い注文の verify を実行しレスポンスを返す
pub(super) async fn verify_payment_order(app: &Router, token: &str, order_id: &str) -> Response {
    app.clone()
        .oneshot(with_peer(
            Request::post(format!("/payments/orders/{order_id}/verify"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap()
}

/// テスト用: 外部ライターが write_lock と BEGIN を保持した状態を作る。
/// `started` を受け取った時点でロックは保持されており、`release` を送ると
/// COMMIT してロックを解放する。tx 外書き込みの mutation を検出するために使う。
pub(super) fn spawn_lock_holding_writer(
    db: Arc<libsql::Connection>,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let writer = tokio::spawn(async move {
        // 本番の書き込みと同じ順序: write_lock を取ってから BEGIN する。
        let guard = crate::write_lock(&db).await.unwrap().lock_owned().await;
        let tx = db.transaction().await.unwrap();
        tx.execute("INSERT INTO users (user_hash) VALUES ('lock_holder')", ())
            .await
            .unwrap();
        started_tx.send(()).unwrap();
        release_rx.await.unwrap();
        tx.commit().await.unwrap();
        drop(guard);
    });
    (started_rx, release_tx, writer)
}

/// テスト用: tracing の event message を収集する Layer。
/// 周期 tick がロック待ちをスキップしたときの warn を検出するために使う。
#[derive(Clone, Default)]
pub(super) struct LogMessages(Arc<std::sync::Mutex<Vec<String>>>);

impl LogMessages {
    pub(super) fn contains(&self, needle: &str) -> bool {
        self.0
            .lock()
            .unwrap()
            .iter()
            .any(|message| message.contains(needle))
    }

    /// 起動時/周期の同名ログを区別するため、完全一致でも探せるようにする。
    pub(super) fn contains_exact(&self, message: &str) -> bool {
        self.0.lock().unwrap().iter().any(|entry| entry == message)
    }
}

pub(super) struct MessageVisitor<'a>(&'a mut String);

impl tracing::field::Visit for MessageVisitor<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            use std::fmt::Write as _;
            let _ = write!(self.0, "{value:?}");
        }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LogMessages {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut message = String::new();
        event.record(&mut MessageVisitor(&mut message));
        self.0.lock().unwrap().push(message);
    }
}

/// テスト用: write_lock と BEGIN を保持したまま期限切れ通報を作るライター。
/// 周期 tick の finalize が write_lock 待ちになる状況を作るために使う。
pub(super) fn spawn_report_lock_holding_writer(
    db: Arc<libsql::Connection>,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let writer = tokio::spawn(async move {
        let guard = crate::write_lock(&db).await.unwrap().lock_owned().await;
        let tx = db.transaction().await.unwrap();
        tx.execute(
            "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T', 'Novel', 'owner', 'abc', 'Reported')",
            (),
        )
        .await
        .unwrap();
        tx.execute(
            "INSERT INTO reports (report_id, target_cid, reason, deadline_at)
             VALUES (1, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T', 'due', datetime('now', '-1 day'))",
            (),
        )
        .await
        .unwrap();
        started_tx.send(()).unwrap();
        release_rx.await.unwrap();
        tx.commit().await.unwrap();
        drop(guard);
    });
    (started_rx, release_tx, writer)
}

// ---------------------------------------------------------------------------
// RS256（RSA 秘密鍵演算）のテスト
// ---------------------------------------------------------------------------

/// テスト用の RSA 秘密鍵（PKCS#8 PEM）を TestRng で生成する。
pub(super) fn test_rsa_private_pem() -> String {
    use rsa::pkcs8::EncodePrivateKey;
    let mut rng = TestRng::new();
    let private_key = PrivateKey::new(&mut rng, 2048).expect("generate test RSA key");
    private_key
        .to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)
        .expect("encode test RSA key")
        .to_string()
}

/// DEC-01: 署名付き年齢属性の adapter を mock 経路で検証するためのアプリ。
pub(super) async fn setup_verified_age_app(
    age_policy: common::age::AgePolicy,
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

    let state = Arc::new(AppState {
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
        payment_receiving_xpub: None,
        payment_verifier: None,
        // OIDC 未設定のため audience のフォールバックは空文字列。
        oidc: None,
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy,
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    (build_router(state), db)
}

pub(super) fn trusted_age_policy() -> common::age::AgePolicy {
    common::age::AgePolicy {
        enforcement_mode: common::age::AgeEnforcementMode::TrustedAttributeRequired,
        trusted_issuers: vec!["jpki-test".to_string()],
        ..common::age::AgePolicy::default()
    }
}

/// 検証済み属性クレームを含む `/auth/verify` の本文。
pub(super) fn verified_verify_body(nonce: &str, issuer: &str, audience: &str) -> String {
    serde_json::json!({
        "presentation_token": "mock_token",
        "nonce": nonce,
        "public_key_der": null,
        // 自己申告は成人として不十分な値。信頼属性経路では使われないことを検証する。
        "birth_date": "2010-01-01",
        "country_code": "JP",
        "verified_claims": {
            "birthdate": "2000-01-01",
            "country": "JP",
            "audience": audience,
            "attribute": {
                "issuer": issuer,
                "signed_subject": "age-over-20",
                "nonce": nonce
            }
        }
    })
    .to_string()
}

pub(super) async fn post_verify(app: &Router, body: String) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// モデレーション用の最小アプリ（content は Reviewed 中、report 1 が存在）
pub(super) async fn setup_mod_app() -> (Router, libsql::Connection) {
    setup_mod_app_with_operators(&[]).await
}

/// 運用者（セルフホストの所有者）を設定したモデレーション用アプリ
pub(super) async fn setup_mod_app_with_operators(
    operators: &[&str],
) -> (Router, libsql::Connection) {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('owner')", ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T', 'Illustration', 'owner', 'abc', 'Reported')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO reports (report_id, target_cid, reason) VALUES (1, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T', 'test')",
        (),
    )
    .await
    .unwrap();

    let state = Arc::new(AppState {
        db: Arc::new(db.clone()),
        read_db: crate::ReadDbPool::single_shared(Arc::new(db.clone())),
        http_client: test_http_client(),
        jwt_keys: test_jwt_keys(),
        allow_mock_auth: true,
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
        moderation_operators: Arc::new(
            operators
                .iter()
                .map(|value| value.to_string())
                .collect::<std::collections::HashSet<_>>(),
        ),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![],
    });
    (build_router(state), db)
}

/// /auth/refresh へリクエストし、(status, _new_refresh_cookie, body) を返す。
pub(super) async fn post_refresh(
    app: &Router,
    token: &str,
) -> (StatusCode, String, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/refresh")
                .header(header::COOKIE, format!("refresh_token={token}"))
                .header(header::ORIGIN, "http://localhost:8080")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let status = response.status();
    let new_refresh = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|part| part.trim().strip_prefix("refresh_token="))
        .unwrap_or_default()
        .to_string();
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    (status, new_refresh, body)
}

/// 中立化 URL イベントを 1 件送信する（既定 count を使う）。
pub(super) fn client_event_request(body: Body) -> Request<Body> {
    with_peer(
        Request::post("/metrics/client-events")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap(),
        test_ipv6_peer(),
    )
}

// ---- R5-02: お気に入り / ブックマーク ----

/// お気に入り操作を送る。ユーザー ID は本文に載せず、認証トークンの sub だけに依存する。
pub(super) async fn send_favorite_request(
    app: &Router,
    method: axum::http::Method,
    token: &str,
    cid: &str,
    body: Body,
) -> (StatusCode, serde_json::Value) {
    let uri = format!("/content/{cid}/favorite");
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(method)
                .uri(uri.as_str())
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(body)
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    (status, value)
}

pub(super) async fn post_favorite(
    app: &Router,
    token: &str,
    cid: &str,
) -> (StatusCode, serde_json::Value) {
    send_favorite_request(app, axum::http::Method::POST, token, cid, Body::empty()).await
}

pub(super) async fn favorite_count(db: &libsql::Connection, sub: &str, cid: &str) -> i64 {
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM favorites WHERE user_hash = ? AND cid = ?",
            (sub.to_string(), cid.to_string()),
        )
        .await
        .unwrap();
    rows.next().await.unwrap().unwrap().get(0).unwrap()
}

// ---- R5-09: 透明性ダッシュボード（運用者限定の認証内集計） ----

/// 認証付きで `/mod/stats` を呼ぶ（`None` なら認証ヘッダなし）。
pub(super) async fn send_mod_stats_request(app: &Router, sub: Option<&str>) -> Response {
    let mut request = Request::get("/mod/stats");
    if let Some(sub) = sub {
        request = request.header(
            "authorization",
            format!("Bearer {}", generate_token(TEST_JWT_SECRET, sub).await),
        );
    }
    app.clone()
        .oneshot(with_peer(
            request.body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap()
}

pub(super) fn audit_count(month: &str, new_status: &str, count: i64) -> ModAuditCountRow {
    ModAuditCountRow {
        month: month.to_string(),
        new_status: new_status.to_string(),
        count,
    }
}

// ---- R2-PUBLISHED-SERVER / ADR-0008 段階2: 公開集計ルート ----

/// 認証付きで `/mod/stats/public` を呼ぶ（`None` なら認証ヘッダなし）。
pub(super) async fn send_public_mod_stats_request(app: &Router, sub: Option<&str>) -> Response {
    let mut request = Request::get("/mod/stats/public");
    if let Some(sub) = sub {
        request = request.header(
            "authorization",
            format!("Bearer {}", generate_token(TEST_JWT_SECRET, sub).await),
        );
    }
    app.clone()
        .oneshot(with_peer(
            request.body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap()
}
