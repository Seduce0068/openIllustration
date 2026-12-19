use super::*;

/// R1-23: pending は上限まで登録でき、上限超過は 429 で拒否される。
#[tokio::test]
async fn test_oidc_pending_limit_rejects_excess_registration() {
    let (_app, oidc, _mock, _db) = setup_app_with_oidc().await;
    let max = crate::oidc::MAX_PENDING_AUTH;

    for i in 0..max {
        let state = format!("pending-{i}");
        oidc.register_pending(state.clone(), crate::oidc::OidcState::test_pending(&state))
            .expect("registration up to the limit must succeed");
    }
    assert_eq!(oidc.pending_count(), max);

    let error = oidc
        .register_pending(
            "overflow".to_string(),
            crate::oidc::OidcState::test_pending("overflow"),
        )
        .expect_err("registration beyond the limit must fail");
    assert!(
        matches!(error, AppError::TooManyRequests(_)),
        "unexpected error: {error:?}"
    );
    assert_eq!(
        oidc.pending_count(),
        max,
        "rejected registration must not be stored"
    );
}

/// R1-23: 上限に達した状態で `/auth/oidc/start` が 429 を返す。
#[tokio::test]
async fn test_oidc_start_returns_429_when_pending_full() {
    let (app, oidc, _mock, _db) = setup_app_with_oidc().await;
    let max = crate::oidc::MAX_PENDING_AUTH;
    for i in 0..max {
        let state = format!("pending-{i}");
        oidc.register_pending(state.clone(), crate::oidc::OidcState::test_pending(&state))
            .expect("registration up to the limit must succeed");
    }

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
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("too many pending OIDC authorizations")
    );
    assert_eq!(
        oidc.pending_count(),
        max,
        "a rejected start must not add another pending entry"
    );
}

/// R1-23: 期限切れエントリは登録時に掃除され、上限に空きができる。
#[tokio::test]
async fn test_oidc_pending_limit_purges_expired_entries() {
    let (_app, oidc, _mock, _db) = setup_app_with_oidc().await;
    let max = crate::oidc::MAX_PENDING_AUTH;
    for i in 0..max {
        let state = format!("pending-{i}");
        oidc.register_pending(state.clone(), crate::oidc::OidcState::test_pending(&state))
            .expect("registration up to the limit must succeed");
    }

    let expired = "pending-0";
    oidc.expire_pending(expired);
    assert!(
        oidc.pending_nonce(expired).is_some(),
        "the helper only rewinds created_at"
    );

    oidc.register_pending(
        "fresh".to_string(),
        crate::oidc::OidcState::test_pending("fresh"),
    )
    .expect("an expired entry must free capacity");
    assert_eq!(oidc.pending_count(), max);
    assert!(
        oidc.pending_nonce(expired).is_none(),
        "expired entry must be purged"
    );
    assert_eq!(oidc.pending_nonce("fresh").as_deref(), Some("fresh"));
}

/// 起動時/周期 sweep: 期限切れ pending を件数付きで回収し、map を空にする。
#[tokio::test]
async fn test_oidc_sweep_expired_pending_empties_store() {
    let (_app, oidc, _mock, _db) = setup_app_with_oidc().await;
    let states: Vec<String> = (0..3).map(|i| format!("stale-{i}")).collect();
    // register_pending 自体が期限切れを掃除するため、全件登録してから期限切れにする。
    for state in &states {
        oidc.register_pending(state.clone(), crate::oidc::OidcState::test_pending(state))
            .expect("registration must succeed");
    }
    for state in &states {
        oidc.expire_pending(state);
    }
    assert_eq!(oidc.pending_count(), states.len());

    assert_eq!(oidc.sweep_expired_pending(), states.len());
    assert_eq!(oidc.pending_count(), 0);
    for state in &states {
        assert!(oidc.pending_nonce(state).is_none());
    }
    assert_eq!(oidc.sweep_expired_pending(), 0, "sweep must be idempotent");

    // 回収後は新規登録が可能で、フロー用の pending として残る。
    oidc.register_pending(
        "after-sweep".to_string(),
        crate::oidc::OidcState::test_pending("after-sweep"),
    )
    .expect("registration after sweep must succeed");
    assert_eq!(oidc.pending_count(), 1);
    assert_eq!(
        oidc.pending_nonce("after-sweep").as_deref(),
        Some("after-sweep")
    );
}

/// sweep は期限切れだけを回収し、生きている pending を使う OIDC フローは壊さない。
#[tokio::test]
async fn test_oidc_sweep_keeps_start_callback_flow() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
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

    // register_pending は登録時に期限切れを掃除するため、start 後に期限切れを仕込む。
    oidc.register_pending(
        "stale".to_string(),
        crate::oidc::OidcState::test_pending("stale"),
    )
    .expect("registration must succeed");
    oidc.expire_pending("stale");
    assert_eq!(oidc.pending_count(), 2);

    assert_eq!(oidc.sweep_expired_pending(), 1);
    assert_eq!(oidc.pending_count(), 1);
    let nonce = oidc
        .pending_nonce(&auth_state)
        .expect("sweep must keep fresh pending");
    *mock.nonce.lock().unwrap() = Some(nonce);

    let response = app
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
    assert!(oidc.pending_nonce(&auth_state).is_none());
    assert_eq!(oidc.pending_count(), 0);
}

/// 起動時 purge 群に OIDC pending sweep が組み込まれていることを検証する。
/// ここを外すと期限切れ pending が register/take まで残るため timeout で失敗する。
#[tokio::test]
async fn test_moderation_finalizer_sweeps_expired_oidc_pending_on_startup() {
    let (_app, oidc, _mock, db) = setup_app_with_oidc().await;
    oidc.register_pending(
        "stale-startup".to_string(),
        crate::oidc::OidcState::test_pending("stale-startup"),
    )
    .expect("registration must succeed");
    oidc.register_pending(
        "fresh-startup".to_string(),
        crate::oidc::OidcState::test_pending("fresh-startup"),
    )
    .expect("registration must succeed");
    // 両方登録してから期限切れにする（登録時に purge が走るため）。
    oidc.expire_pending("stale-startup");
    assert_eq!(oidc.pending_count(), 2);

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    let finalizer = tokio::spawn(crate::run_moderation_finalizer(
        db,
        Some(oidc.clone()),
        Duration::from_secs(3600),
        shutdown_rx,
        Arc::new(crate::Metrics::default()),
        None,
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        while oidc.pending_nonce("stale-startup").is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("startup purge must sweep expired OIDC pending");
    assert_eq!(
        oidc.pending_count(),
        1,
        "fresh pending must survive startup purge"
    );
    assert_eq!(
        oidc.pending_nonce("fresh-startup").as_deref(),
        Some("fresh-startup")
    );

    shutdown_tx.send(()).expect("shutdown signal");
    finalizer.await.expect("finalizer task must stop cleanly");
}

/// finalizer の tick / 処理件数 / 最終成功時刻カウンタが実際に進むことを検証する。
#[tokio::test]
async fn test_finalizer_metrics_increment() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    // 起動時回収で 1 件処理されるよう期限切れトークンを置く。
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
             VALUES ('expired-metric', 'u', 'f', '2000-01-01T00:00:00+00:00')",
        (),
    )
    .await
    .unwrap();

    let metrics = Arc::new(crate::Metrics::default());
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    // R2-SERVER: 周期 tick のレート制限キー回収をこのテストで固定する。
    let rate_limit = Arc::new(crate::RateLimitState::new(
        governor::RateLimiter::keyed(governor::Quota::per_minute(
            std::num::NonZeroU32::new(60).unwrap(),
        )),
        1,
        1,
    ));
    let finalizer = tokio::spawn(crate::run_moderation_finalizer(
        db,
        None,
        Duration::from_millis(20),
        shutdown_rx,
        Arc::clone(&metrics),
        Some(rate_limit),
    ));

    tokio::time::timeout(Duration::from_secs(5), async {
        while metrics.finalizer_ticks.load(Ordering::Relaxed) == 0
            || metrics.finalizer_processed.load(Ordering::Relaxed) == 0
            || metrics.rate_limiter_sweeps.load(Ordering::Relaxed) == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("finalizer counters must advance");

    shutdown_tx.send(()).expect("shutdown signal");
    finalizer.await.expect("finalizer task must stop cleanly");

    assert!(metrics.finalizer_ticks.load(Ordering::Relaxed) >= 1);
    assert!(metrics.finalizer_processed.load(Ordering::Relaxed) >= 1);
    assert!(metrics.finalizer_last_success_secs.load(Ordering::Relaxed) > 0);
    // キー回収 sweep が回ったことと、キー数ゲージが更新されたことを固定する。
    assert!(metrics.rate_limiter_sweeps.load(Ordering::Relaxed) >= 1);
}

/// R1-23: 上限近くまで埋まっていても OIDC start/callback フローは成立する。
#[tokio::test]
async fn test_oidc_pending_limit_keeps_start_callback_flow() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let max = crate::oidc::MAX_PENDING_AUTH;
    for i in 0..max - 1 {
        let state = format!("pending-{i}");
        oidc.register_pending(state.clone(), crate::oidc::OidcState::test_pending(&state))
            .expect("registration up to the limit must succeed");
    }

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
    assert_eq!(oidc.pending_count(), max);

    let nonce = oidc.pending_nonce(&auth_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(nonce);
    let response = app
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
    assert!(
        oidc.pending_nonce(&auth_state).is_none(),
        "callback must consume the pending entry"
    );
    assert_eq!(oidc.pending_count(), max - 1);
}

/// ADR-0002: state は単回消費であり、再利用は拒否する。
#[tokio::test]
async fn test_oidc_callback_rejects_reused_state() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;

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
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    let nonce = oidc.pending_nonce(&auth_state).unwrap();
    *mock.nonce.lock().unwrap() = Some(nonce);

    let uri = format!("/auth/oidc/callback?code=test-code&state={auth_state}");
    let state_cookie = format!("oidc_state={auth_state}");
    let first = app
        .clone()
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(header::COOKIE, state_cookie.as_str())
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);

    let second = app
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(header::COOKIE, state_cookie.as_str())
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::BAD_REQUEST);
}

/// ADR-0002: IDトークンの nonce 不一致を拒否する。
#[tokio::test]
async fn test_oidc_rejects_nonce_mismatch() {
    let (app, _oidc, mock, _db) = setup_app_with_oidc().await;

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
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    *mock.nonce.lock().unwrap() = Some("wrong-nonce".to_string());

    let response = app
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// at_hash が access_token と一致しない ID トークンは 401 で拒否される
#[tokio::test]
async fn test_oidc_rejects_at_hash_mismatch() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    *mock.at_hash_override.lock().unwrap() = Some("wrong-at-hash".to_string());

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
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    // nonce は正当値を埋め込み、at_hash 検証の拒否だけを観測できるようにする。
    let nonce = oidc.pending_nonce(&auth_state).unwrap();
    *mock.nonce.lock().unwrap() = Some(nonce);

    let response = app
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("at_hash mismatch"),
        "client must receive the at_hash rejection: {text}"
    );
}

/// R1-19 / ADR-0002: 未来の nbf を持つ ID トークンは 401 で拒否される。
/// clock skew (60 秒) を十分に超える値を設定し、validate_nbf が効くことを確認する。
#[tokio::test]
async fn test_oidc_rejects_future_nbf() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let now = chrono::Utc::now().timestamp() as usize;
    *mock.nbf_override.lock().unwrap() = Some(now + 3600);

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
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    let nonce = oidc.pending_nonce(&auth_state).unwrap();
    *mock.nonce.lock().unwrap() = Some(nonce);

    let response = app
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("ID token validation failed"),
        "client must receive the nbf rejection: {text}"
    );
}

/// R1-19: nbf は Option なので、クレーム欠落時も従来どおり受理される。
#[tokio::test]
async fn test_oidc_accepts_missing_nbf() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    *mock.omit_nbf.lock().unwrap() = true;

    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    assert_eq!(body["authorized"], true);
}

/// R1-19: clock skew (60 秒) 内の未来 nbf は受理される（既存の有効トークンも壊れない）。
#[tokio::test]
async fn test_oidc_accepts_nbf_within_clock_skew() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let now = chrono::Utc::now().timestamp() as usize;
    *mock.nbf_override.lock().unwrap() = Some(now + 30);

    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    assert_eq!(body["authorized"], true);
}

/// JWKS 未登録の鍵で署名された ID トークンは 401 で拒否される
#[tokio::test]
async fn test_oidc_rejects_id_token_signed_by_unknown_key() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;

    // kid は正規鍵と同じ "test-kid" のまま、署名鍵のみ差し替える。
    let forged = p256::ecdsa::SigningKey::from_slice(&[0x02u8; 32]).unwrap();
    *mock.forged_key_der.lock().unwrap() = Some(forged.to_pkcs8_der().unwrap().as_bytes().to_vec());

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
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    let nonce = oidc.pending_nonce(&auth_state).unwrap();
    *mock.nonce.lock().unwrap() = Some(nonce);

    let response = app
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("ID token validation failed"),
        "client must receive the signature rejection: {text}"
    );
}

/// kid を持たない ID トークンは 401 で拒否される
#[tokio::test]
async fn test_oidc_rejects_id_token_without_kid() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    *mock.omit_kid.lock().unwrap() = true;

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
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().unwrap().to_string();
    let nonce = oidc.pending_nonce(&auth_state).unwrap();
    *mock.nonce.lock().unwrap() = Some(nonce);

    let response = app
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("ID token has no kid"),
        "client must receive the kid rejection: {text}"
    );
}
