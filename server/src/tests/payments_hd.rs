use super::*;

/// JPYC: 円→Wei 変換の境界。0 / 上限超え / i64・u64 境界を拒否し、上限値まで正確に変換する。
#[test]
fn test_jpy_to_wei_bounds() {
    // 1 円 = 10^18 wei（JPYC_DECIMALS = 18）。
    assert_eq!(
        crate::payments::jpy_to_wei(1).unwrap(),
        10u128.pow(18).to_string()
    );
    // 1,000,000 円 = 10^24 wei。u64::MAX (≈1.8e19) を確実に超えるため u128 演算が必要。
    let max_wei = crate::payments::jpy_to_wei(MAX_ORDER_JPY).unwrap();
    assert_eq!(
        max_wei,
        (u128::from(MAX_ORDER_JPY) * 10u128.pow(18)).to_string()
    );
    assert_eq!(max_wei.len(), 25);

    // 0 と上限超えは拒否する。i64::MAX / u64::MAX も乗算前に拒否し、オーバーフローしない。
    let expected_error = format!("amount_jpy must be between 1 and {MAX_ORDER_JPY}");
    for invalid in [0u64, MAX_ORDER_JPY + 1, i64::MAX as u64, u64::MAX] {
        let err = crate::payments::jpy_to_wei(invalid).unwrap_err();
        assert!(
            matches!(&err, AppError::BadRequest(msg) if msg == &expected_error),
            "unexpected error for {invalid}: {err}"
        );
    }
}

/// JPYC: DB 保存形式の wei 文字列から円建て金額を導出する境界。
/// 10^18 スケールで割り切れる値のみ受理し、商が u64 を超える値は拒否する。
#[test]
fn test_amount_jpy_from_wei_bounds() {
    const WEI_PER_JPY: u128 = 1_000_000_000_000_000_000;

    // 成功: 1 円 = 10^18 wei。注文上限分の wei も上限の円へ戻る。
    assert_eq!(
        crate::payments::amount_jpy_from_wei(&WEI_PER_JPY.to_string()).unwrap(),
        1u64
    );
    let max_wei = (u128::from(MAX_ORDER_JPY) * WEI_PER_JPY).to_string();
    assert_eq!(
        crate::payments::amount_jpy_from_wei(&max_wei).unwrap(),
        MAX_ORDER_JPY
    );
    // この関数が検証するのは u64 範囲まで。注文上限の検証は呼び出し側の責務。
    let u64_max_wei = (u128::from(u64::MAX) * WEI_PER_JPY).to_string();
    assert_eq!(
        crate::payments::amount_jpy_from_wei(&u64_max_wei).unwrap(),
        u64::MAX
    );

    // 拒否: 商が u64 を超える (u64::MAX + 1 円分)。u128 の範囲内で検証する。
    let over_u64_wei = (u128::from(u64::MAX) + 1) * WEI_PER_JPY;
    let err = crate::payments::amount_jpy_from_wei(&over_u64_wei.to_string()).unwrap_err();
    assert!(
        matches!(&err, AppError::Internal(msg) if msg.contains("exceeds u64 JPY")),
        "unexpected error for {over_u64_wei}: {err}"
    );

    // 拒否: 0 wei と 10^18 スケールで 0 になる先頭ゼロ付き文字列。
    // jpy_to_wei(0) と同じく「注文金額は正」という契約に揃え、Internal で fail-closed にする。
    for zero in ["0", "000000000000000000"] {
        let err = crate::payments::amount_jpy_from_wei(zero).unwrap_err();
        assert!(
            matches!(&err, AppError::Internal(msg) if msg == "amount_wei is zero"),
            "unexpected error for {zero:?}: {err}"
        );
    }

    // 拒否: 数値として解析できない文字列 (空文字・非数字・負数・小数・空白混入・16進表記)
    // と u128::MAX を超える桁数 (parse::<u128> のオーバーフローも fail-closed で Internal)。
    for invalid in ["", "abc", "-1", "1.5", " 1", "0x1"]
        .iter()
        .map(|s| s.to_string())
        .chain(std::iter::once(format!("{}0", u128::MAX)))
    {
        let err = crate::payments::amount_jpy_from_wei(&invalid).unwrap_err();
        assert!(
            matches!(&err, AppError::Internal(msg) if msg.contains("invalid amount_wei")),
            "unexpected error for {invalid:?}: {err}"
        );
    }
}

/// JPYC: `checked_div(scale).filter(|jpy| jpy * scale == wei)` の回帰。
/// 割り切れない wei を切り捨てて整数円として受理しないことを固定する。
#[test]
fn test_amount_jpy_from_wei_rejects_indivisible_wei() {
    const WEI_PER_JPY: u128 = 1_000_000_000_000_000_000;

    // 1 wei は 0 円、scale/2 は半円、scale±1 も整数円にならない。
    // 注文上限分に 1 wei を足した値も同じく拒否する。
    for wei in [
        1u128,
        WEI_PER_JPY / 2,
        WEI_PER_JPY - 1,
        WEI_PER_JPY + 1,
        u128::from(MAX_ORDER_JPY) * WEI_PER_JPY + 1,
    ] {
        let err = crate::payments::amount_jpy_from_wei(&wei.to_string()).unwrap_err();
        assert!(
            matches!(&err, AppError::Internal(msg) if msg.contains("not a whole JPY amount")),
            "wei {wei} must be rejected as indivisible: {err}"
        );
    }
}

/// JPYC: 対応 4 チェーンの必要確認数と、未対応チェーンの i64::MAX 分岐。
#[test]
fn test_required_confirmations_by_chain() {
    assert_eq!(crate::payments::required_confirmations(1), 32);
    assert_eq!(crate::payments::required_confirmations(137), 256);
    assert_eq!(crate::payments::required_confirmations(43114), 12);
    assert_eq!(crate::payments::required_confirmations(8217), 12);

    // 未対応チェーンは i64::MAX を返し、どんな確認数でも FINALIZED に到達できないようにする。
    for unsupported in [0i64, 2, 10, -1, i64::MAX] {
        assert_eq!(
            crate::payments::required_confirmations(unsupported),
            i64::MAX
        );
    }
}

/// JPYC: 署名復元の入力エラー（非 hex / 65 バイト以外 / 不正 recovery id / 復元失敗）。
#[test]
fn test_recover_ethereum_address_rejects_invalid_signatures() {
    let message = b"openIllustration payment order boundary";

    // 非 hex は hex::decode で拒否する（長さガードを通すため 0x 込み 132 文字）。
    let non_hex = format!("0x{}", "zz".repeat(65));
    let err = crate::payments::recover_ethereum_address(message, &non_hex).unwrap_err();
    assert!(
        matches!(&err, AppError::BadRequest(msg) if msg == "signature must be hex"),
        "unexpected error: {err}"
    );

    // 64 バイト（130 文字）は長さガードを通り、65 バイト検査で拒否する。
    let short = format!("0x{}", "11".repeat(64));
    let err = crate::payments::recover_ethereum_address(message, &short).unwrap_err();
    assert!(
        matches!(&err, AppError::BadRequest(msg) if msg == "signature must be 65 bytes"),
        "unexpected error: {err}"
    );

    // 66 バイト（134 文字）は hex::decode 前の長さガードで拒否する。
    let long = format!("0x{}", "11".repeat(66));
    let err = crate::payments::recover_ethereum_address(message, &long).unwrap_err();
    assert!(
        matches!(&err, AppError::BadRequest(msg) if msg == "signature hex must be 130 or 132 characters"),
        "unexpected error: {err}"
    );

    // recovery id が 0/1/27/28 以外は拒否する。
    let mut signature = vec![0x11u8; 65];
    for v in [2u8, 26, 29, 255] {
        signature[64] = v;
        let encoded = format!("0x{}", hex::encode(&signature));
        let err = crate::payments::recover_ethereum_address(message, &encoded).unwrap_err();
        assert!(
            matches!(&err, AppError::BadRequest(msg) if msg == "invalid signature recovery id"),
            "unexpected error: {err}"
        );
    }

    // r=5 は secp256k1 曲線上に存在しない x 座標なので復元に失敗する（s=1 は有効なスカラー）。
    let mut signature = [0u8; 65];
    signature[31] = 5;
    signature[63] = 1;
    signature[64] = 0;
    let encoded = format!("0x{}", hex::encode(signature));
    let err = crate::payments::recover_ethereum_address(message, &encoded).unwrap_err();
    assert!(
        matches!(&err, AppError::Unauthorized(msg) if msg == "signature recovery failed"),
        "unexpected error: {err}"
    );
}

/// JPYC: hex::decode 前に署名文字列長を検査し、130/132 文字以外を早期 BadRequest で拒否する。
#[test]
fn test_recover_ethereum_address_rejects_oversized_hex_before_decode() {
    let message = b"openIllustration payment order oversized signature";
    let guard_error = "signature hex must be 130 or 132 characters";

    for len in [8, 129, 131, 133, 1_000_000] {
        let candidate = "a".repeat(len);
        let err = crate::payments::recover_ethereum_address(message, &candidate).unwrap_err();
        assert!(
            matches!(&err, AppError::BadRequest(msg) if msg == guard_error),
            "length {len} must be rejected by the pre-decode guard, got {err}"
        );
    }

    // 0x 付きも「文字列全体の長さ」で判定されるため、同じく早期拒否される。
    let oversized = format!("0x{}", "ab".repeat(100_000));
    let err = crate::payments::recover_ethereum_address(message, &oversized).unwrap_err();
    assert!(
        matches!(&err, AppError::BadRequest(msg) if msg == guard_error),
        "unexpected error: {err}"
    );

    // 対照: 130 / 132 文字はガードを通り、65 バイトの復元処理まで進む。
    // 0xaa は recovery id として不正なので "invalid signature recovery id" が返る。
    for candidate in ["a".repeat(130), format!("0x{}", "a".repeat(130))] {
        let err = crate::payments::recover_ethereum_address(message, &candidate).unwrap_err();
        assert!(
            matches!(&err, AppError::BadRequest(msg) if msg == "invalid signature recovery id"),
            "length {} must pass the hex-length guard, got {err}",
            candidate.len()
        );
    }
}

/// JPYC: 0x プレフィックス無しの署名と 27/28 形式の recovery id も同じアドレスへ復元する。
#[test]
fn test_recover_ethereum_address_accepts_hex_variants() {
    let message = b"openIllustration payment order signature variants";
    let wallet_key = SigningKey::from_slice(&[0x42u8; 32]).expect("valid k256 test scalar");
    let expected = crate::payments::address_from_verifying_key(wallet_key.verifying_key());

    let mut hasher = Keccak256::new();
    hasher.update(format!("\x19Ethereum Signed Message:\n{}", message.len()).as_bytes());
    hasher.update(message);
    let digest = hasher.finalize();
    let (signature, recovery_id) = wallet_key.sign_prehash_recoverable(&digest);
    let signature_bytes = signature.to_bytes();

    for recovery_byte in [recovery_id.to_byte(), recovery_id.to_byte() + 27] {
        let mut raw = signature_bytes.to_vec();
        raw.push(recovery_byte);
        let encoded = hex::encode(&raw);
        // 0x 付き／無しの両方を受け付ける。
        for candidate in [encoded.as_str(), format!("0x{encoded}").as_str()] {
            let recovered = crate::payments::recover_ethereum_address(message, candidate).unwrap();
            assert_eq!(recovered, expected);
        }
    }
}

/// JPYC: expires_at == now の境界も期限切れとして扱う（<= 判定）。
#[test]
fn test_order_expiry_boundary_is_inclusive() {
    let now = "2026-01-01T00:00:00+00:00";
    assert!(crate::payments::is_order_expired(now, now));
    assert!(crate::payments::is_order_expired(
        "2025-12-31T23:59:59+00:00",
        now
    ));
    assert!(!crate::payments::is_order_expired(
        "2026-01-01T00:00:01+00:00",
        now
    ));
}

/// JPYC: 小数秒の桁数（0/3/6/9）やタイムゾーン表記が違っても RFC3339 の
/// 時刻として比較し、辞書順比較のような前後逆転を起こさない。
#[test]
fn test_order_expiry_parses_rfc3339_fractional_digits() {
    // 同一時刻を小数秒ありで表したもの。辞書順では ".000+00:00" が "+00:00" より
    // 後に来る（'.' > '+'）ため文字列比較なら有効と誤判定されるが、
    // 境界 <= により期限切れが正しい。3/6/9 桁でも同様。
    for expires_at in [
        "2026-01-01T00:00:00.000+00:00",
        "2026-01-01T00:00:00.000000+00:00",
        "2026-01-01T00:00:00.000000000+00:00",
    ] {
        assert!(
            crate::payments::is_order_expired(expires_at, "2026-01-01T00:00:00+00:00"),
            "{expires_at} は now と同一時刻なので期限切れ"
        );
    }

    // 3 桁の `.000Z` は 9 桁の `.000000001+00:00` より 1ns 前なので期限切れ。
    // 辞書順では 'Z'(0x5A) > '0'(0x30) のため前後が逆転する。
    assert!(crate::payments::is_order_expired(
        "2026-01-01T00:00:00.000Z",
        "2026-01-01T00:00:00.000000001+00:00",
    ));

    // 9 桁の未来時刻（境界より 1ns 後）は有効。
    assert!(!crate::payments::is_order_expired(
        "2026-01-01T00:00:00.000000001+00:00",
        "2026-01-01T00:00:00+00:00",
    ));

    // タイムゾーン表記違い：+09:00 の 09:00 は UTC の 00:00 と同一時刻。
    assert!(crate::payments::is_order_expired(
        "2026-01-01T09:00:00+09:00",
        "2026-01-01T00:00:00+00:00",
    ));

    // パースできない値は fail-closed（期限切れ扱い）。now 側も同様。
    for (expires_at, now) in [
        ("not-a-rfc3339-date", "2026-01-01T00:00:00+00:00"),
        ("2026-01-01T00:00:00+00:00", "not-a-rfc3339-date"),
    ] {
        assert!(
            crate::payments::is_order_expired(expires_at, now),
            "パース失敗は fail-closed: {expires_at} / {now}"
        );
    }
}

/// JPYC: non-hardened パス m/44'/60'/0'/0/{index} の上限 2^31-1 を超える値は
/// 受取アドレス再利用を防ぐため拒否する。
#[test]
fn test_derivation_index_bounds() {
    assert_eq!(crate::payments::derivation_index_to_u32(0).unwrap(), 0u32);
    assert!(crate::payments::derivation_index_to_u32(-1).is_err());
    // 上限 2^31-1 (=2147483647) は許可。
    let max_non_hardened = (1i64 << 31) - 1;
    assert_eq!(
        crate::payments::derivation_index_to_u32(max_non_hardened).unwrap(),
        max_non_hardened as u32
    );
    // 上限 +1 (=2^31) は拒否。
    assert!(crate::payments::derivation_index_to_u32(1i64 << 31).is_err());
}

/// JPYC: BIP44派生が決定的で、indexごとに異なるアドレスを返す。
#[test]
fn test_derive_receiving_address() {
    let xpub = test_hd_account_xpub();
    let first = crate::payments::derive_receiving_address(&xpub, 0).unwrap();
    let again = crate::payments::derive_receiving_address(&xpub, 0).unwrap();
    let second = crate::payments::derive_receiving_address(&xpub, 1).unwrap();
    assert_eq!(first, again);
    assert_ne!(first, second);
    assert!(crate::payments::is_valid_eth_address(&first));
    assert!(crate::payments::is_valid_eth_address(&second));
}

/// JPYC: 注文ごとに異なる受取アドレスを派生する。
#[tokio::test]
async fn test_payment_orders_derive_unique_addresses() {
    let xpub = test_hd_account_xpub();
    let (app, _db) = setup_app_with_hd_payments(&xpub).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let mut addresses = Vec::new();

    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/payments/orders")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "chain_id": 137,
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
        assert_eq!(response.status(), StatusCode::OK);
        let created: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        addresses.push(created["recipient_address"].as_str().unwrap().to_string());
    }

    assert_ne!(addresses[0], addresses[1]);
    assert!(crate::payments::is_valid_eth_address(&addresses[0]));
    assert!(crate::payments::is_valid_eth_address(&addresses[1]));
}

/// JPYC: 注文作成リクエストを送り、状態コードと JSON 本文を返す（テスト専用）。
/// 検証対象は並行注文の受取先・index なので、コンテンツと金額は常に同じ値を使う。
async fn post_order_request(
    app: &Router,
    token: &str,
    chain_id: i64,
    wallet_address: &str,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/payments/orders")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "chain_id": chain_id,
                        "wallet_address": wallet_address,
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
    let status = response.status();
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    (status, body)
}

/// テスト用: 保存済み注文の `(derivation_index, recipient_address)` を index 順で返す。
/// NULL（固定受取アドレス）は SQLite の並び順で先に来る。
async fn stored_order_derivations(db: &libsql::Connection) -> Vec<(Option<i64>, String)> {
    let mut rows = db
        .query(
            "SELECT derivation_index, recipient_address FROM payment_orders
              ORDER BY derivation_index, order_id",
            (),
        )
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let index: Option<i64> = row.get(0).unwrap();
        let address: String = row.get(1).unwrap();
        out.push((index, address));
    }
    out
}

/// R1-26: 同一 xpub・同一 DB への並行注文は連番の derivation_index と、
/// 異なる受取先アドレスを得る（書き込みトランザクション内の原子的予約）。
#[tokio::test]
async fn test_parallel_orders_derive_sequential_indices_and_unique_addresses() {
    let xpub = test_hd_account_xpub();
    let (app, db) = setup_app_with_hd_payments(&xpub).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let tasks: Vec<_> = (0..2)
        .map(|_| {
            let app = app.clone();
            let token = token.clone();
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                barrier.wait().await;
                post_order_request(
                    &app,
                    &token,
                    137,
                    "0x1111111111111111111111111111111111111111",
                )
                .await
            })
        })
        .collect();

    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    for (status, body) in &results {
        assert_eq!(*status, StatusCode::OK, "並行注文が失敗した: {body}");
    }

    let mut returned: Vec<String> = results
        .iter()
        .map(|(_, body)| body["recipient_address"].as_str().unwrap().to_string())
        .collect();
    returned.sort();
    assert_ne!(returned[0], returned[1], "受取先アドレスが重複した");

    let stored = stored_order_derivations(&db).await;
    assert_eq!(stored.len(), 2);
    assert_eq!(
        stored.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
        vec![Some(0), Some(1)],
        "derivation_index は 0,1 の連番であること"
    );
    let mut addresses: Vec<String> = stored.iter().map(|(_, a)| a.clone()).collect();
    addresses.sort();
    assert_eq!(addresses, returned, "応答と保存済みの受取先が一致すること");
}

/// R1-26: 同じ内容の並行注文は UNIQUE 違反で失敗せず、全件成功する。
#[tokio::test]
async fn test_identical_parallel_orders_all_succeed() {
    const CONCURRENCY: usize = 5;
    let xpub = test_hd_account_xpub();
    let (app, db) = setup_app_with_hd_payments(&xpub).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let barrier = Arc::new(tokio::sync::Barrier::new(CONCURRENCY));
    let tasks: Vec<_> = (0..CONCURRENCY)
        .map(|_| {
            let app = app.clone();
            let token = token.clone();
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                barrier.wait().await;
                post_order_request(
                    &app,
                    &token,
                    137,
                    "0x1111111111111111111111111111111111111111",
                )
                .await
            })
        })
        .collect();

    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    for (status, body) in &results {
        assert_eq!(*status, StatusCode::OK, "UNIQUE 違反で失敗した: {body}");
    }

    let stored = stored_order_derivations(&db).await;
    assert_eq!(stored.len(), CONCURRENCY);
    assert_eq!(
        stored.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
        (0..CONCURRENCY as i64).map(Some).collect::<Vec<_>>(),
        "全注文に異なる連番が割り当てられること"
    );
    let unique: std::collections::HashSet<&String> = stored.iter().map(|(_, a)| a).collect();
    assert_eq!(unique.len(), CONCURRENCY, "受取先アドレスは全件異なること");
}

/// R1-26 回帰: 固定受取アドレス設定では derivation_index=NULL のまま複数注文できる。
#[tokio::test]
async fn test_fixed_receiving_address_keeps_derivation_index_null() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    for _ in 0..3 {
        let (status, body) = post_order_request(&app, &token, 137, receiving).await;
        assert_eq!(status, StatusCode::OK, "固定アドレス注文が失敗した: {body}");
        assert_eq!(body["recipient_address"].as_str().unwrap(), receiving);
    }

    let stored = stored_order_derivations(&db).await;
    assert_eq!(stored.len(), 3);
    assert!(
        stored
            .iter()
            .all(|(index, address)| index.is_none() && address == receiving),
        "固定受取アドレスでは index が NULL のまま再利用されること"
    );
}

/// 固定受取アドレス設定でも並行注文が全件成功し、order が全件保存される。
#[tokio::test]
async fn test_fixed_receiving_address_parallel_orders_all_saved() {
    const CONCURRENCY: usize = 5;
    let receiving = "0x1111111111111111111111111111111111111111";
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let barrier = Arc::new(tokio::sync::Barrier::new(CONCURRENCY));
    let tasks: Vec<_> = (0..CONCURRENCY)
        .map(|_| {
            let app = app.clone();
            let token = token.clone();
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                barrier.wait().await;
                post_order_request(
                    &app,
                    &token,
                    137,
                    "0x1111111111111111111111111111111111111111",
                )
                .await
            })
        })
        .collect();

    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    for (status, body) in &results {
        assert_eq!(*status, StatusCode::OK, "並行注文が失敗した: {body}");
        assert_eq!(body["recipient_address"].as_str().unwrap(), receiving);
    }

    let stored = stored_order_derivations(&db).await;
    assert_eq!(stored.len(), CONCURRENCY, "全注文が保存されること");
    assert!(
        stored
            .iter()
            .all(|(index, address)| index.is_none() && address == receiving),
        "固定受取アドレスでは index が NULL のまま再利用されること"
    );
}

/// 固定アドレス分岐の INSERT も HD 分岐と同じく write_lock を通ることを検証する。
/// mutation で `insert_payment_order(&state.db, ...)` に戻すと、ロック保持中に
/// リクエストが完了してしまうため失敗する。
#[tokio::test]
async fn test_fixed_address_order_waits_for_write_transaction() {
    let receiving = "0x1111111111111111111111111111111111111111";
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) = setup_app_with_payments(receiving, verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let app_for_task = app.clone();
    let token_for_task = token.clone();
    let mut order_task = tokio::spawn(async move {
        post_order_request(&app_for_task, &token_for_task, 137, receiving).await
    });
    tokio::task::yield_now().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut order_task)
            .await
            .is_err(),
        "固定アドレス注文は書き込みトランザクションの完了を待つべき"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let (status, body) = tokio::time::timeout(Duration::from_secs(5), &mut order_task)
        .await
        .expect("order must finish after the write transaction commits")
        .unwrap();
    assert_eq!(status, StatusCode::OK, "ロック解放後は成功すること: {body}");
    assert_eq!(body["recipient_address"].as_str().unwrap(), receiving);

    let stored = stored_order_derivations(&db).await;
    assert_eq!(stored.len(), 1, "注文が 1 件保存されること");
    assert!(
        stored
            .iter()
            .all(|(index, address)| index.is_none() && address == receiving)
    );
}

/// R1-26: 不正 chain_id / wallet_address で拒否した注文は derivation_index を消費しない。
#[tokio::test]
async fn test_rejected_orders_do_not_consume_derivation_index() {
    let xpub = test_hd_account_xpub();
    let (app, db) = setup_app_with_hd_payments(&xpub).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let wallet = "0x1111111111111111111111111111111111111111";

    let (status, _) = post_order_request(&app, &token, 999_999, wallet).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "不正 chain_id は拒否される"
    );
    let (status, _) = post_order_request(&app, &token, 137, "0xnot-an-address").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "不正 wallet_address は拒否される"
    );

    for _ in 0..2 {
        let (status, body) = post_order_request(&app, &token, 137, wallet).await;
        assert_eq!(status, StatusCode::OK, "正しい注文が失敗した: {body}");
    }

    let stored = stored_order_derivations(&db).await;
    assert_eq!(stored.len(), 2, "拒否された注文は保存されない");
    assert_eq!(
        stored.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
        vec![Some(0), Some(1)],
        "拒否注文で index が飛ばないこと"
    );
}

// ---- 注文とコンテンツ価格の照合 ----

async fn post_order_json(app: &Router, token: &str, body: serde_json::Value) -> StatusCode {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/payments/orders")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    response.status()
}

#[tokio::test]
async fn test_order_requires_matching_content_price() {
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) =
        setup_app_with_payments("0x1111111111111111111111111111111111111111", verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    for amount in [999u64, 1001, 1] {
        let status = post_order_json(
            &app,
            &token,
            json!({
                "chain_id": 137,
                "wallet_address": "0x1111111111111111111111111111111111111111",
                "cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z",
                "amount_jpy": amount,
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "amount {amount} must be rejected"
        );
    }
}

/// price が NULL の Approved 行は一覧と同じく 0 として扱い、
/// 価格不正（購入不可）として 400 を返す。生 price を読むと NULL の
/// i64 変換失敗で 500 になるため、その回帰を検証する。
#[tokio::test]
async fn test_order_rejects_null_price_as_bad_request() {
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) =
        setup_app_with_payments("0x1111111111111111111111111111111111111111", verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z";

    // fixture の Approved 行を NULL price に変更する（一覧側の NULL ケースと同じ状態）。
    db.execute("UPDATE contents SET price = NULL WHERE cid = ?", [cid])
        .await
        .unwrap();

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/payments/orders")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "chain_id": 137,
                        "wallet_address": "0x1111111111111111111111111111111111111111",
                        "cid": cid,
                        "amount_jpy": 1000,
                    })
                    .to_string(),
                ))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();

    let status = response.status();
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "NULL price must be rejected as a bad request, not 500: {body}"
    );
    assert_eq!(body["error"], "amount_jpy must match the content price");
}

#[tokio::test]
async fn test_order_rejects_unknown_or_non_approved_content() {
    let verifier = Arc::new(MockVerifier::default());
    let (app, db) =
        setup_app_with_payments("0x1111111111111111111111111111111111111111", verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, price)
             VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111b', 'Novel', 'test_user', 'abc', 'Reported', 1000)",
        (),
    )
    .await
    .unwrap();

    let base = json!({
        "chain_id": 137,
        "wallet_address": "0x1111111111111111111111111111111111111111",
        "amount_jpy": 1000,
    });
    let mut unknown = base.clone();
    unknown["cid"] = json!("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111m");
    assert_eq!(
        post_order_json(&app, &token, unknown).await,
        StatusCode::NOT_FOUND
    );

    let mut reported = base;
    reported["cid"] = json!("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111b");
    assert_eq!(
        post_order_json(&app, &token, reported).await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn test_order_rejects_invalid_cid_before_price_lookup() {
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) =
        setup_app_with_payments("0x1111111111111111111111111111111111111111", verifier).await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let status = post_order_json(
        &app,
        &token,
        json!({
            "chain_id": 137,
            "wallet_address": "0x1111111111111111111111111111111111111111",
            "cid": "not/a/cid",
            "amount_jpy": 1000,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_order_records_content_cid() {
    let verifier = Arc::new(MockVerifier::default());
    let (app, _db) =
        setup_app_with_payments("0x1111111111111111111111111111111111111111", verifier).await;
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
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let order_id = body["order_id"].as_str().unwrap();

    let response = app
        .oneshot(with_peer(
            Request::get(format!("/payments/orders/{order_id}"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let order: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(
        order["cid"],
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111Z"
    );
}
