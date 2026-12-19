use super::*;

/// 決済: 期限切れ注文へのウォレット紐付けを拒否する。
#[tokio::test]
async fn test_bind_wallet_rejects_elapsed_expiry() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _amount) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    db.execute(
        "UPDATE payment_orders SET expires_at = ? WHERE order_id = ?",
        ("2000-01-01T00:00:00+00:00".to_string(), order_id.clone()),
    )
    .await
    .unwrap();

    let message = crate::payments::wallet_bind_message_v2(&order_id, 137, &wallet, receiving, 1000);
    let mut hasher = Keccak256::new();
    hasher.update(format!("\x19Ethereum Signed Message:\n{}", message.len()).as_bytes());
    hasher.update(message.as_bytes());
    let digest = hasher.finalize();
    let (signature, recovery_id) = wallet_key.sign_prehash_recoverable(&digest);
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
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// 盲署名対策: 注文IDのみを署名対象にした旧形式の署名は受理されない。
#[tokio::test]
async fn test_bind_wallet_rejects_legacy_order_only_signature() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;

    // 旧形式（注文IDのみ）で署名する。金額・送金先・チェーンが確認できないため拒否される。
    let message = format!("openIllustration payment order {order_id}");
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // 競合ケース: 他ライターが status を PENDING 以外へ進めた場合は 409 で拒否し、
    // wallet_bound を書き換えない（verify_order と同じ単一ライター契約）。
    db.execute(
        "UPDATE payment_orders SET status = ? WHERE order_id = ?",
        (crate::payments::STATUS_MISMATCH, order_id.clone()),
    )
    .await
    .unwrap();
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
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("order status changed during wallet binding"),
        "conflict must use the fixed 409 wording: {text}"
    );
    let mut rows = db
        .query(
            "SELECT wallet_bound FROM payment_orders WHERE order_id = ?",
            [order_id],
        )
        .await
        .unwrap();
    let bound: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(bound, 0, "conflicting bind must not stamp wallet_bound");
}

/// 決済: status が PENDING のまま expires_at を過ぎた注文を拒否し EXPIRED へ更新する。
#[tokio::test]
async fn test_payment_verify_rejects_elapsed_expiry() {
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
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei,
    });

    // status は PENDING のまま、expires_at だけを過去にする。
    db.execute(
        "UPDATE payment_orders SET expires_at = ? WHERE order_id = ?",
        ("2000-01-01T00:00:00+00:00".to_string(), order_id.clone()),
    )
    .await
    .unwrap();

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(
        String::from_utf8_lossy(&body).contains("order has expired"),
        "rejection must come from elapsed expiry"
    );

    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id.clone()],
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let status: String = row.get(0).unwrap();
    assert_eq!(status, crate::payments::STATUS_EXPIRED);
}

/// 決済: 検証 I/O の間に期限を過ぎた注文は FINALIZED へ進まず 400 で拒否される。
/// 読み取った古い status を期待する CAS の前に、tx 内の最新 expires_at で再判定する。
#[tokio::test]
async fn test_payment_verify_rechecks_expiry_after_verification() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(ExpiryAdvancingVerifier {
        db: std::sync::OnceLock::new(),
        verification: PaymentVerification {
            chain_id: 137,
            tx_hash: "0xtoctou".to_string(),
            log_index: 0,
            block_number: 100,
            confirmations: 256,
            from: wallet.clone(),
            to: receiving.to_string(),
            amount_wei: "1000000000000000000000".to_string(),
        },
    });
    let (app, db) = setup_app_with_payments(receiving, verifier.clone()).await;
    verifier
        .db
        .set(Arc::clone(&db))
        .expect("test database must be set once");
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "expiry during verification must not reach FINALIZED"
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(
        String::from_utf8_lossy(&body).contains("order has expired"),
        "rejection must come from the post-verification expiry recheck"
    );

    let mut rows = db
        .query(
            "SELECT status, tx_hash, confirmations FROM payment_orders WHERE order_id = ?",
            [order_id.clone()],
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let status: String = row.get(0).unwrap();
    let tx_hash: Option<String> = row.get(1).unwrap();
    let confirmations: i64 = row.get(2).unwrap();
    assert_eq!(status, crate::payments::STATUS_EXPIRED);
    assert!(
        tx_hash.is_none() && confirmations == 0,
        "the expired order must not receive the verified transfer"
    );
}

/// 決済: status が EXPIRED の注文は拒否される。
#[tokio::test]
async fn test_payment_verify_rejects_expired_order() {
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
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei,
    });

    db.execute(
        "UPDATE payment_orders SET status = ? WHERE order_id = ?",
        (crate::payments::STATUS_EXPIRED, order_id.clone()),
    )
    .await
    .unwrap();

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("order is no longer verifiable"),
        "client must receive the expired rejection: {text}"
    );
}

/// 期限切れ注文への bind は write_lock 経由で EXPIRED 更新し、競合下でも 500 にならない。
/// mutation で EXPIRED 更新を tx 外の `db.execute` に戻すと、ロック保持中に
/// リクエストが完了してしまうため失敗する。
#[tokio::test]
async fn test_expired_bind_waits_for_write_transaction() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;

    // status は PENDING のまま期限だけを過去にする。
    db.execute(
        "UPDATE payment_orders SET expires_at = ? WHERE order_id = ?",
        ("2000-01-01T00:00:00+00:00".to_string(), order_id.clone()),
    )
    .await
    .unwrap();

    // 実フローに合わせて有効な v2 署名を作る（期限チェックは署名検証より前）。
    let message = crate::payments::wallet_bind_message_v2(&order_id, 137, &wallet, receiving, 1000);
    let mut hasher = Keccak256::new();
    hasher.update(format!("\x19Ethereum Signed Message:\n{}", message.len()).as_bytes());
    hasher.update(message.as_bytes());
    let digest = hasher.finalize();
    let (signature, recovery_id) = wallet_key.sign_prehash_recoverable(&digest);
    let mut sig_bytes = signature.to_bytes().to_vec();
    sig_bytes.push(recovery_id.to_byte());
    let signature = format!("0x{}", hex::encode(sig_bytes));

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let app_for_task = app.clone();
    let token_for_task = token.clone();
    let order_id_for_task = order_id.clone();
    let mut bind_task = tokio::spawn(async move {
        app_for_task
            .oneshot(with_peer(
                Request::post(format!("/payments/orders/{order_id_for_task}/bind"))
                    .header("authorization", format!("Bearer {token_for_task}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "signature": signature }).to_string()))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap()
    });
    tokio::task::yield_now().await;

    // tx 外の生 execute なら write_lock をバイパスしてここで完了してしまう。
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut bind_task)
            .await
            .is_err(),
        "期限切れ bind は書き込みトランザクションの完了を待つべき"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let response = tokio::time::timeout(Duration::from_secs(5), &mut bind_task)
        .await
        .expect("bind must finish after the write transaction commits")
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("order has expired"),
        "rejection must come from elapsed expiry: {text}"
    );

    // EXPIRED 更新がコミットされていること。
    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(status, crate::payments::STATUS_EXPIRED);
}

/// 期限切れ注文への verify も write_lock 経由で EXPIRED 更新し、競合下で 500 にならない。
#[tokio::test]
async fn test_expired_verify_waits_for_write_transaction() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, _) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    db.execute(
        "UPDATE payment_orders SET expires_at = ? WHERE order_id = ?",
        ("2000-01-01T00:00:00+00:00".to_string(), order_id.clone()),
    )
    .await
    .unwrap();

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let app_for_task = app.clone();
    let token_for_task = token.clone();
    let order_id_for_task = order_id.clone();
    let mut verify_task = tokio::spawn(async move {
        verify_payment_order(&app_for_task, &token_for_task, &order_id_for_task).await
    });
    tokio::task::yield_now().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut verify_task)
            .await
            .is_err(),
        "期限切れ verify は書き込みトランザクションの完了を待つべき"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let response = tokio::time::timeout(Duration::from_secs(5), &mut verify_task)
        .await
        .expect("verify must finish after the write transaction commits")
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("order has expired"),
        "rejection must come from elapsed expiry: {text}"
    );

    let mut rows = db
        .query(
            "SELECT status FROM payment_orders WHERE order_id = ?",
            [order_id],
        )
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(status, crate::payments::STATUS_EXPIRED);
}

/// JPYC: 確認数が規定未満の送金は CONFIRMING で保持される。
#[tokio::test]
async fn test_payment_verify_keeps_confirming_until_threshold() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let wallet_key = SigningKey::from_slice(&[0x11u8; 32]).expect("valid k256 test scalar");
    let wallet = crate::payments::address_from_verifying_key(wallet_key.verifying_key());
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) = setup_app_with_payments(receiving, verifier.clone()).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let (order_id, amount_wei) = create_payment_order(&app, &token, &wallet, 137, 1000).await;
    bind_payment_order(&app, &token, &order_id, &wallet_key, 137, receiving, 1000).await;

    // Polygon (chain 137) の必要確認数は 256。1 不足の状態を再現する。
    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 100,
        confirmations: 255,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: amount_wei.clone(),
    });

    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::OK);
    let order: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(
        order["status"], "CONFIRMING",
        "order below the confirmation threshold must stay CONFIRMING"
    );
    assert_eq!(order["confirmations"], 255);

    // 2回目: 同じ送金で確認数が進展した場合は再 verify でき、FINALIZED へ進む。
    // 同一注文内の tx_hash 再利用は UNIQUE 制約で拒否されない（別注文との衝突のみ拒否）。
    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 105,
        confirmations: 256,
        from: wallet.clone(),
        to: receiving.to_string(),
        amount_wei: amount_wei.clone(),
    });
    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "re-verifying the same transaction as confirmations progress must succeed"
    );
    let order: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(order["status"], "FINALIZED");
    assert_eq!(order["confirmations"], 256);

    // 確定済み注文は再 verify しても状態が変わらない（再編成で確定を戻さない）。
    *verifier.verification.lock().unwrap() = Some(PaymentVerification {
        chain_id: 137,
        tx_hash: "0xabc".to_string(),
        log_index: 0,
        block_number: 110,
        confirmations: 1,
        from: wallet,
        to: receiving.to_string(),
        amount_wei,
    });
    let response = verify_payment_order(&app, &token, &order_id).await;
    assert_eq!(response.status(), StatusCode::OK);
    let order: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(
        order["status"], "FINALIZED",
        "finalized orders must stay final"
    );
    assert_eq!(
        order["confirmations"], 256,
        "confirmations must not regress"
    );
}
