use super::*;

/// JPYC: 注文作成、ウォレット所有証明、送金検証、確定。
#[tokio::test]
async fn test_payment_order_lifecycle() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) = setup_app_with_payments(receiving, verifier.clone()).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/payments/orders")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "chain_id": 137,
                        "wallet_address": wallet,
                        "cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z",
                        "amount_jpy": 1000,
                    })
                    .to_string(),
                ))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let created: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(created["amount_wei"], "1000000000000000000000");
    assert_eq!(created["recipient_address"], receiving);
    let order_id = created["order_id"].as_str().unwrap().to_string();

    let message = crate::payments::wallet_bind_message_v2(&order_id, 137, &wallet, receiving, 1000);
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
    assert_eq!(response.status(), StatusCode::OK);

    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: created["amount_wei"].as_str().unwrap().to_string(),
    });

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post(format!("/payments/orders/{order_id}/verify"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let order: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(order["status"], "FINALIZED");
    assert_eq!(order["tx_hash"], "0xabc");
    assert_eq!(order["confirmations"], 256);
}

/// JPYC: 未対応チェーンは注文作成を拒否する。
#[tokio::test]
async fn test_payment_order_rejects_unsupported_chain() {
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) =
        setup_app_with_payments("0x1111111111111111111111111111111111111111", verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .oneshot(with_peer(
            Request::post("/payments/orders")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "chain_id": 999,
                        "wallet_address": "0x1111111111111111111111111111111111111111",
                        "cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z",
                        "amount_jpy": 1000,
                    })
                    .to_string(),
                ))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// JPYC: 注文のウォレットと異なる署名は拒否する。
#[tokio::test]
async fn test_payment_order_rejects_wrong_wallet_signature() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let other_key = SigningKey::from_slice(&[0x22u8; 32]).expect("valid k256 test scalar");
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/payments/orders")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "chain_id": 137,
                        "wallet_address": wallet,
                        "cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z",
                        "amount_jpy": 1000,
                    })
                    .to_string(),
                ))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let created: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let order_id = created["order_id"].as_str().unwrap().to_string();

    let message = crate::payments::wallet_bind_message_v2(&order_id, 137, &wallet, receiving, 1000);
    let mut hasher = Keccak256::new();
    hasher.update(format!("\x19Ethereum Signed Message:\n{}", message.len()).as_bytes());
    hasher.update(message.as_bytes());
    let digest = hasher.finalize();
    let (signature, recovery_id) = other_key.sign_prehash_recoverable(&digest);
    let mut sig_bytes = signature.to_bytes().to_vec();
    sig_bytes.push(recovery_id.to_byte());

    let response = app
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// 回帰固定: 同一 ppid / cid / 受取先 / 金額の注文は正当に複数作成できる。
///
/// 部分 UNIQUE (ppid, cid, recipient_address, amount_wei) は却下済み。根拠:
/// 同じコンテンツを同じ金額で複数回購入するのは正当なユースケースであり、
/// 注文の同一性は order_id（UUID）で識別される。signature bind も order_id 単位で
/// 行われるため、部分 UNIQUE は 2 回目以降の正当な注文を作成不能にする。
/// 既存の UNIQUE (chain_id, tx_hash, log_index) はオンチェーン送金の二重計上を
/// 防ぐものであり、注文作成回数を制限するものではない。
/// payments.rs は担当外のため、却下根拠はこのテスト側に記録する。
#[tokio::test]
async fn test_duplicate_ppid_cid_recipient_amount_orders_are_allowed() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let (first_id, first_amount) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    let (second_id, second_amount) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    assert_ne!(
        first_id, second_id,
        "each order must have a distinct order_id"
    );
    assert_eq!(first_amount, second_amount);

    let mut rows = db
        .query(
            "SELECT order_id, ppid, cid, recipient_address, amount_wei
               FROM payment_orders WHERE order_id IN (?, ?)
              ORDER BY order_id",
            (first_id.clone(), second_id.clone()),
        )
        .await
        .unwrap();
    let mut stored = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let order_id: String = row.get(0).unwrap();
        let ppid: String = row.get(1).unwrap();
        let cid: String = row.get(2).unwrap();
        let recipient: String = row.get(3).unwrap();
        let amount: String = row.get(4).unwrap();
        stored.push((order_id, ppid, cid, recipient, amount));
    }
    assert_eq!(stored.len(), 2, "both legitimate orders must be stored");
    let keys: Vec<_> = stored
        .iter()
        .map(|(_, ppid, cid, recipient, amount)| {
            (
                ppid.as_str(),
                cid.as_str(),
                recipient.as_str(),
                amount.as_str(),
            )
        })
        .collect();
    let expected = keys[0];
    assert!(
        keys.iter().all(|key| *key == expected),
        "all four fields must match"
    );
    assert_eq!(keys[0].0, "test_user", "ppid is the token sub");
    assert_eq!(keys[0].1, "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z");
    assert_eq!(keys[0].2, receiving);
    assert_eq!(keys[0].3, first_amount.as_str());
}

/// R1-25: 検証中に状態が変わった注文は CAS で拒否し、上書きしない。
#[tokio::test]
async fn test_payment_verify_cas_rejects_stale_status() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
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
    let verification = PaymentVerification {
        chain_id: 137,
        tx_hash: "0xrace".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: "1000000000000000000000".to_string(),
    };
    let verifier = Arc::new(RacingVerifier {
        db: db.clone(),
        verification,
    });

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
        payment_receiving_address: Some(receiving.to_string()),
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
    let app = build_router(shared_state);
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status,
        crate::payments::STATUS_MISMATCH,
        "stale write must not win"
    );
}

/// 2 段目 CAS: 1 段目の DETECTED 遷移後、2 段目の UPDATE 直前に status が
/// 書き換えられた場合は 409 を返し、2 段目の値で上書きしてはならない。
#[tokio::test]
async fn test_payment_verify_stage2_cas_rejects_race_after_detected() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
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
    let verification = PaymentVerification {
        chain_id: 137,
        tx_hash: "0xstage2race".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: "1000000000000000000000".to_string(),
    };
    let verifier = Arc::new(Stage2RacingVerifier {
        db: db.clone(),
        verification,
    });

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
        payment_receiving_address: Some(receiving.to_string()),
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
    let app = build_router(shared_state);
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    // 他ノードのコミット済み書き換えを模して、先に status を MISMATCH にする。
    // この値は verify_order のトランザクション外なので 409 後も残る。
    db.execute(
        "UPDATE payment_orders SET status = ? WHERE order_id = ?",
        (crate::payments::STATUS_MISMATCH, order_id.clone()),
    )
    .await
    .unwrap();
    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id.clone()],
        )
        .await
        .unwrap();
    let before: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        before,
        crate::payments::STATUS_MISMATCH,
        "1 段目の CAS は読み取った status (MISMATCH) を期待するため、ここから始める"
    );

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(
        response.status(),
        StatusCode::CONFLICT,
        "second-stage CAS must reject a 0-row update"
    );

    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    // 1 段目で DETECTED に遷移した直後にトリガが MISMATCH へ書き換えるため、
    // 2 段目の `WHERE status = 'DETECTED'` は 0 件になる。CAS 失敗時は
    // トランザクション全体がロールバックされ、他ノードが書き換えた値が残る。
    assert_eq!(
        status,
        crate::payments::STATUS_MISMATCH,
        "stage 2 must not overwrite the externally rewritten status (got {status})"
    );
}

/// MISMATCH は terminal 状態。再検証で DETECTED / FINALIZED へ進まないことを固定する。
#[tokio::test]
async fn test_payment_verify_mismatch_is_terminal() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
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
    let verifier = Arc::new(MockVerifier::default());
    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xmismatch-reverify".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: "1000000000000000000000".to_string(),
    });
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
        payment_receiving_address: Some(receiving.to_string()),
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
    let app = build_router(shared_state);
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    // 他ノードの確定済み不一致判定を模して MISMATCH にする。
    db.execute(
        "UPDATE payment_orders SET status = ? WHERE order_id = ?",
        (crate::payments::STATUS_MISMATCH, order_id.clone()),
    )
    .await
    .unwrap();

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert!(
        response.status() == StatusCode::CONFLICT || response.status() == StatusCode::BAD_REQUEST,
        "MISMATCH must not be reverted to DETECTED/FINALIZED"
    );
    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id.clone()],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status,
        crate::payments::STATUS_MISMATCH,
        "MISMATCH must remain terminal after re-verification"
    );
}

/// R1-24: ウォレット所有証明の記録が無い注文は verify を拒否する。
#[tokio::test]
async fn test_payment_verify_requires_wallet_binding() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xunbound".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: "1000000000000000000000".to_string(),
    });
    let (app, _db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&body).contains("wallet ownership is not bound"));

    // バインド後は受理される（金額は注文と一致させる）。
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;
    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// JPYC: 送金内容が注文と一致しない場合は 400 で拒否し、注文を MISMATCH にする。
#[tokio::test]
async fn test_payment_verify_rejects_transfer_mismatch() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier.clone()).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, amount_wei) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    // 金額だけが注文と異なる送金検証結果を設定する。
    let wrong_amount = (amount_wei.parse::<u128>().unwrap() + 1).to_string();
    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: wrong_amount,
    });

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("transfer does not match the order"),
        "client must receive the mismatch rejection: {text}"
    );

    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id.clone()],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status,
        crate::payments::STATUS_MISMATCH,
        "mismatched order must be marked as MISMATCH"
    );
}

/// MISMATCH マーキングも CAS 検査対象であり、検証中に status が外部書き換えされた
/// 場合は 409 を返し、書き換え後の値を上書きしない。
#[tokio::test]
async fn test_payment_verify_mismatch_cas_conflict() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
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
    let verification = PaymentVerification {
        chain_id: 137,
        tx_hash: "0xmismatchrace".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        // 注文と金額が不一致 → MISMATCH マーキング経路へ入る。
        amount_wei: "1".to_string(),
    };
    // RacingVerifier は load_order の後に status を外部書き換えするため、
    // 読み取った古い status を期待する MISMATCH 更新は 0 件になる。
    let verifier = Arc::new(RacingVerifier {
        db: db.clone(),
        verification,
    });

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
        payment_receiving_address: Some(receiving.to_string()),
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
    let app = build_router(shared_state);
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("order status changed during mismatch marking"),
        "client must receive the mismatch CAS conflict: {text}"
    );

    // 外部書き換え値（MISMATCH）がそのまま残り、400 にも化けないことを確認する。
    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status,
        crate::payments::STATUS_MISMATCH,
        "externally rewritten status must remain untouched"
    );
}

/// 回帰: verifier が返す amount_wei に先頭ゼロが付いても、DB 保存値と数値として
/// 等しければ送金一致として受理される（文字列表記差の誤判定を防ぐ）。
#[tokio::test]
async fn test_payment_verify_accepts_leading_zero_amount_wei() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) = setup_app_with_payments(receiving, verifier.clone()).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, amount_wei) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    // 同じ値の先頭ゼロ付き表記。文字列比較なら不一致だが数値比較では等価。
    let padded_amount = format!("00{amount_wei}");
    assert_ne!(padded_amount, amount_wei);
    assert_eq!(
        padded_amount.parse::<u128>().unwrap(),
        amount_wei.parse::<u128>().unwrap()
    );
    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: padded_amount,
    });

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::OK);
    let order: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(
        order["status"], "FINALIZED",
        "numerically equal amount must not be marked as MISMATCH"
    );
}

/// 回帰: verifier が返す amount_wei が非数値なら Internal で拒否し、
/// MISMATCH 遷移も行わない（fail-closed）。
#[tokio::test]
async fn test_payment_verify_rejects_non_numeric_amount_wei_as_internal() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier.clone()).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _amount_wei) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: "not-a-number".to_string(),
    });

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "unparsable amount_wei must be handled as Internal (fail-closed)"
    );

    // パース失敗は不一致判定ではないため、注文を MISMATCH に進めない。
    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id.clone()],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(status, crate::payments::STATUS_PENDING);
}

/// JPYC: 同一送金の再利用は拒否される（UNIQUE(chain_id, tx_hash, log_index)）。
#[tokio::test]
async fn test_payment_verify_rejects_reused_transaction() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) = setup_app_with_payments(receiving, verifier.clone()).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_a, amount_wei) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_a, &wallet_key, 137, receiving, 1000).await;
    let (order_b, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_b, &wallet_key, 137, receiving, 1000).await;

    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: amount_wei.clone(),
    });

    let first = verify_payment_order(&app, &token, &order_a).await;
    assert_eq!(first.status(), StatusCode::OK, "first use must be accepted");

    let second = verify_payment_order(&app, &token, &order_b).await;
    assert_eq!(second.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(second.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("transaction is already used by another order"),
        "client must receive the reuse rejection: {text}"
    );
}

/// JPYC: UNIQUE 違反以外の DB エラーは「送金の再利用」として 400 にせず 500 にする。
#[tokio::test]
async fn test_payment_verify_maps_non_unique_db_error_to_internal() {
    // 内部エラーのマスクは AppState の注入値（既定 false）で決まり、
    // 環境変数を触らず並列実行しても競合しない。

    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier.clone()).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, amount_wei) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xdef".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei,
    });

    // verify の CAS 更新だけを意図的に失敗させる。紐付け更新より後にトリガを張るため、
    // 準備段階は通常どおり成功する。RAISE(ABORT) は UNIQUE 違反ではない DB エラーとなる。
    db.execute(
        &format!(
            "CREATE TRIGGER fail_verify_update BEFORE UPDATE ON payment_orders
             WHEN NEW.order_id = '{order_id}'
             BEGIN
                 SELECT RAISE(ABORT, 'injected database failure');
             END"
        ),
        (),
    )
    .await
    .unwrap();

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "non-UNIQUE DB errors must not be reported as transaction reuse"
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("Internal server error"),
        "internal details must be masked by default: {text}"
    );
    assert!(
        !text.contains("transaction is already used by another order"),
        "must not map non-UNIQUE DB errors to the reuse message: {text}"
    );
}
