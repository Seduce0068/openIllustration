use super::*;

// ---- proptest: 入力境界と仕様不変条件の網羅 ----
//
// fuzz_test.rs の年齢プロパティに続き、CID 検証・金額変換・通報理由要約の
// 「任意入力で panic しない」ことと「仕様から導ける独立な判定」を検証する。
// 実行時間を抑えるため各プロパティの cases は 128 に設定している。
mod property_tests {
    use crate::payments::{MAX_ORDER_JPY, jpy_to_wei};
    use proptest::prelude::*;

    /// CIDv0 の base58btc アルファベット（仕様上の定義をテスト側で持つ）。
    const BASE58BTC: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    /// CIDv1 の base32lower アルファベット（パディング無し）。
    const BASE32LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    const KNOWN_CIDV0: &str = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5AXQfD";
    const KNOWN_CIDV1: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        /// 任意の u64 で panic せず、0 と上限超えは Err、
        /// 範囲内は 10^18 スケールの独立参照値と一致する。
        #[test]
        fn prop_jpy_to_wei_boundaries_and_reference(
            amount in prop_oneof![
                Just(0u64),
                Just(MAX_ORDER_JPY),
                Just(MAX_ORDER_JPY + 1),
                Just(u64::MAX),
                any::<u64>(),
            ]
        ) {
            let result = jpy_to_wei(amount);
            if amount == 0 || amount > MAX_ORDER_JPY {
                prop_assert!(result.is_err(), "amount {amount} must be rejected");
            } else {
                // ADR-0003: JPYC は 10^18 最小単位。範囲内なら u128 で溢れない。
                const WEI_PER_JPY: u128 = 1_000_000_000_000_000_000;
                let expected = (u128::from(amount) * WEI_PER_JPY).to_string();
                prop_assert_eq!(result.expect("in-range amount"), expected);
            }
        }

        /// 任意の文字列（ASCII／Unicode 混入・長さ境界を含む）で panic せず、
        /// 受理された値は CID 仕様の文字集合と形式を満たす。
        #[test]
        fn prop_is_valid_cid_only_accepts_canonical_ascii(
            input in prop_oneof![
                Just(KNOWN_CIDV0.to_string()),
                Just(KNOWN_CIDV1.to_string()),
                Just(String::new()),
                Just("🍣".repeat(50)),
                Just("a".repeat(129)),
                any::<String>(),
            ]
        ) {
            let accepted = common::is_valid_cid(&input);

            // 空・非 ASCII・128 バイト超は実装の上限ガードで必ず拒否される。
            if input.is_empty() || !input.is_ascii() || input.len() > 128 {
                prop_assert!(
                    !accepted,
                    "empty / non-ASCII / oversized input must be rejected: {input:?}"
                );
            }

            // 受理側の独立 oracle: v0 は Qm + base58btc 44 文字（計 46）、
            // v1 は b + base32lower（1 文字以上）。それ以外は受理しない。
            if accepted {
                let v0 = input.len() == 46
                    && input.starts_with("Qm")
                    && input
                        .as_bytes()[2..]
                        .iter()
                        .all(|byte| BASE58BTC.contains(byte));
                let v1 = input.starts_with('b')
                    && input.len() > 1
                    && input
                        .as_bytes()[1..]
                        .iter()
                        .all(|byte| BASE32LOWER.contains(byte));
                prop_assert!(v0 || v1, "unexpected accepted CID shape: {input:?}");
            }

            // 既知の正規 CID を落とす always-false 実装を検出する。
            if input == KNOWN_CIDV0 || input == KNOWN_CIDV1 {
                prop_assert!(accepted, "known valid CID must be accepted: {input:?}");
            }
        }

        /// 任意の Unicode 文字列で panic せず、結果は 120 Unicode 文字以下、
        /// 空文字の対応と冪等性を保つ。
        #[test]
        fn prop_summarize_reason_is_bounded_and_idempotent(input in any::<String>()) {
            let summarized = common::summarize_reason(&input);
            prop_assert!(
                summarized.chars().count() <= 120,
                "summary must fit in 120 chars: {input:?}"
            );
            prop_assert_eq!(
                summarized.is_empty(),
                input.is_empty(),
                "emptiness must be preserved: {:?}",
                input
            );
            prop_assert_eq!(
                common::summarize_reason(&summarized),
                summarized,
                "summarization must be idempotent: {:?}",
                input
            );
        }

        /// PII を含まない文字列は 120 文字まで等価に保たれ、
        /// 超過時は先頭 119 文字 + `…` に切り詰められる（Unicode 境界を守る）。
        #[test]
        fn prop_summarize_reason_truncates_safe_text_at_char_boundary(
            chars in prop::collection::vec(
                prop_oneof![
                    Just('あ'),
                    Just('知'),
                    Just('A'),
                    Just('b'),
                    Just(' '),
                    Just('\n'),
                    Just('🍣'),
                    Just('。'),
                ],
                0..=160usize
            )
        ) {
            // '@' / ':' / '.' / 数字を含まないため PII 置換は発生しない。
            let input: String = chars.into_iter().collect();
            let expected = if input.chars().count() <= 120 {
                input.clone()
            } else {
                let mut truncated: String = input.chars().take(119).collect();
                truncated.push('…');
                truncated
            };
            prop_assert_eq!(common::summarize_reason(&input), expected);
        }
    }
}

// ---- write_lock 回帰: 共有 Connection への autocommit 書き込みを禁止する ----

/// 書き込み tx が write_lock を保持している間、お気に入り追加は完了しない。
/// ロック外の autocommit INSERT だと他 tx の BEGIN に取り込まれ、COMMIT/ROLLBACK
/// のタイミングが外部ライターに握られるため、この待機が回帰を検出する。
#[tokio::test]
async fn test_favorite_write_waits_for_write_lock() {
    let (app, db) = setup_app_with_db().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g";

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let app_for_task = app.clone();
    let token_for_task = token.clone();
    let cid_for_task = cid.to_string();
    let mut favorite_task =
        tokio::spawn(
            async move { post_favorite(&app_for_task, &token_for_task, &cid_for_task).await },
        );
    tokio::task::yield_now().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut favorite_task)
            .await
            .is_err(),
        "favorite INSERT must wait for the in-flight write transaction"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let (status, body) = tokio::time::timeout(Duration::from_secs(5), &mut favorite_task)
        .await
        .expect("favorite must finish after the write transaction commits")
        .unwrap();
    assert_eq!(status, StatusCode::OK, "response: {body}");
    assert_eq!(body, json!({"is_favorite": true}));
    assert_eq!(favorite_count(&db, "test_user", cid).await, 1);
}

/// `/auth/logout` の sid 失効書き込みも write_lock を取得し、
/// 他 tx の完了後に成功する（ロック保持中に 200 を返さない）。
#[tokio::test]
async fn test_logout_write_waits_for_write_lock() {
    let (app, db) = setup_app_with_db().await;
    let sid = "sid-wait-for-write-lock";
    let claims = Claims {
        sub: "test_user".to_string(),
        exp: 10000000000,
        sid: Some(sid.to_string()),
        iat: None,
    };
    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(TEST_JWT_SECRET.as_ref()).unwrap(),
    )
    .unwrap();

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let mut logout_task = tokio::spawn(async move {
        app.clone()
            .oneshot(with_peer(
                Request::post("/auth/logout")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap()
    });
    tokio::task::yield_now().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut logout_task)
            .await
            .is_err(),
        "logout must wait for the in-flight write transaction"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let response = tokio::time::timeout(Duration::from_secs(5), &mut logout_task)
        .await
        .expect("logout must finish after the write transaction commits")
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let mut rows = db
        .query(
            "SELECT sid FROM revoked_sessions WHERE sid = ?",
            [sid.to_string()],
        )
        .await
        .unwrap();
    assert!(
        rows.next().await.unwrap().is_some(),
        "revoked sid must be committed after the lock is released"
    );
}

/// back-channel logout の DB 更新（sid / sub / refresh token）も tx 内で行われ、
/// 外部 HTTP 検証はロック取得より前に完了している。
#[tokio::test]
async fn test_backchannel_logout_write_waits_for_write_lock() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    let claims = jsonwebtoken::decode::<common::Claims>(
        body["token"].as_str().unwrap(),
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let sid = claims.sid.expect("session id");
    let logout_token = mock.logout_token_for_sid_and_sub(&sid, &claims.sub);

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let mut logout_task = tokio::spawn(async move {
        app.clone()
            .oneshot(with_peer(
                Request::post("/auth/backchannel-logout")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("logout_token={logout_token}")))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap()
    });
    tokio::task::yield_now().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut logout_task)
            .await
            .is_err(),
        "back-channel logout must wait for the in-flight write transaction"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let response = tokio::time::timeout(Duration::from_secs(5), &mut logout_task)
        .await
        .expect("back-channel logout must finish after the write transaction commits")
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let mut rows = db
        .query(
            "SELECT sid FROM revoked_sessions WHERE sid = ?",
            [sid.clone()],
        )
        .await
        .unwrap();
    assert!(rows.next().await.unwrap().is_some());
    let mut rows = db
        .query(
            "SELECT sub FROM revoked_subs WHERE sub = ?",
            [claims.sub.clone()],
        )
        .await
        .unwrap();
    assert!(rows.next().await.unwrap().is_some());
}

/// 期限切れレコードの purge（3 種類すべて）も write_lock を取得する。
/// ロックを外すと他 tx の BEGIN 中に DELETE が取り込まれ、ここで完了してしまう。
#[tokio::test]
async fn test_purge_waits_for_write_lock() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES ('expired', 'u', 'f', '2000-01-01T00:00:00+00:00')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO revoked_sessions (sid, revoked_at) VALUES ('old', '2000-01-01 00:00:00')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES ('old', ?)",
        [chrono::Utc::now().timestamp() - 30 * 24 * 60 * 60 - 3600],
    )
    .await
    .unwrap();

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let db_refresh = Arc::clone(&db);
    let db_sessions = Arc::clone(&db);
    let db_subs = Arc::clone(&db);
    let mut refresh_task =
        tokio::spawn(async move { crate::purge_expired_refresh_tokens(&db_refresh).await });
    let mut sessions_task =
        tokio::spawn(async move { crate::purge_stale_revoked_sessions(&db_sessions).await });
    let mut subs_task =
        tokio::spawn(async move { crate::purge_stale_revoked_subs(&db_subs).await });
    tokio::task::yield_now().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut refresh_task)
            .await
            .is_err(),
        "refresh token purge must wait for the in-flight write transaction"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut sessions_task)
            .await
            .is_err(),
        "revoked session purge must wait for the in-flight write transaction"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut subs_task)
            .await
            .is_err(),
        "revoked sub purge must wait for the in-flight write transaction"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let purged = tokio::time::timeout(Duration::from_secs(5), &mut refresh_task)
        .await
        .expect("refresh token purge must finish after the write transaction commits")
        .unwrap()
        .unwrap();
    assert_eq!(purged, Some(1));
    let purged = tokio::time::timeout(Duration::from_secs(5), &mut sessions_task)
        .await
        .expect("revoked session purge must finish after the write transaction commits")
        .unwrap()
        .unwrap();
    assert_eq!(purged, Some(1));
    let purged = tokio::time::timeout(Duration::from_secs(5), &mut subs_task)
        .await
        .expect("revoked sub purge must finish after the write transaction commits")
        .unwrap()
        .unwrap();
    assert_eq!(purged, Some(1));
}

/// 周期 purge は write_lock の取得だけを PURGE_LOCK_WAIT で待ち、
/// ビジーなら SQL を実行せずスキップする（Ok(None)）。
/// mutation でロック取得側の timeout を外すと完了せず失敗する。
#[tokio::test]
async fn test_periodic_purge_skips_without_running_sql_when_lock_is_busy() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES ('expired', 'u', 'f', '2000-01-01T00:00:00+00:00')",
        (),
    )
    .await
    .unwrap();

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(5), async {
        crate::purge_expired_refresh_tokens(&db).await
    })
    .await
    .expect("periodic purge must give up on the write lock within PURGE_LOCK_WAIT")
    .unwrap();
    assert_eq!(
        outcome, None,
        "a busy write lock must be skipped without running SQL"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    // ロックが空けば今度は削除まで完了する（SQL はタイムアウトなしで走る）。
    assert_eq!(
        crate::purge_expired_refresh_tokens(&db).await.unwrap(),
        Some(1)
    );
}

/// 周期 tick の finalize が write_lock 取得でタイムアウトしたときだけ
/// "write lock is busy" の warn を出し、次回 tick に回して shutdown を遅らせない。
/// 2 段構造では SQL の遅延を busy と誤報しないため、warn 文言まで確認する。
/// mutation でロック取得側の timeout を外すとスキップ warn が出ず失敗する。
#[tokio::test]
async fn test_periodic_finalize_lock_wait_is_bounded() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    // contents.owner_hash は users(user_hash) を参照するため、所有者を用意する。
    db.execute("INSERT INTO users (user_hash) VALUES ('owner')", ())
        .await
        .unwrap();

    let logs = LogMessages::default();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    let metrics = Arc::new(crate::Metrics::default());
    let subscriber = tracing_subscriber::layer::SubscriberExt::with(
        tracing_subscriber::registry(),
        logs.clone(),
    );
    // current_thread ランタイムの spawn タスクも同じスレッドで poll されるため、
    // スレッドローカルの default subscriber で finalize の warn を拾える。
    let _subscriber_guard = tracing::subscriber::set_default(subscriber);

    {
        let finalizer = tokio::spawn(crate::run_moderation_finalizer(
            Arc::clone(&db),
            None,
            Duration::from_millis(100),
            shutdown_rx,
            Arc::clone(&metrics),
            None,
        ));
        // 起動時の purge/finalize（ここでは対象 0 件）が終わるのを待つ。
        tokio::time::sleep(Duration::from_millis(200)).await;

        // ライター取得前にスナップショットを取り、差分で finalize 側の
        // インクリメントまで検証できるようにする。
        let lock_busy_before = metrics.finalizer_lock_busy.load(Ordering::Relaxed);

        // ライターが write_lock を保持したまま期限切れ通報を作る。
        let (started, release, writer) = spawn_report_lock_holding_writer(Arc::clone(&db));
        started.await.unwrap();

        // 周期 purge 群（3 × PURGE_LOCK_WAIT）のあと finalize も
        // ロック取得だけ PURGE_LOCK_WAIT で諦め、busy の warn が出るまで待つ。
        tokio::time::timeout(Duration::from_secs(12), async {
            while !logs.contains("Moderation finalization skipped: write lock is busy") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("periodic finalization must give up on the write lock");
        // 1 tick で purge 3 件 + finalize 1 件 = 4 件の増分を確認する。
        // finalize 側の fetch_add を外すと 3 件で止まるためこのアサートが失敗する。
        let lock_busy_delta = metrics
            .finalizer_lock_busy
            .load(Ordering::Relaxed)
            .saturating_sub(lock_busy_before);
        assert!(
            lock_busy_delta >= 4,
            "3 purge skips plus 1 finalize skip must each increment lock_busy (delta={lock_busy_delta})"
        );

        // ロックが保持されたままでも、finalize が PURGE_LOCK_WAIT を超えて
        // 待たないこと（上の warn）を確認できれば、shutdown 分岐は遅延なく選ばれる。
        // tick 分岐が進行中の場合はその分岐が終わってから次回ループで停止するため、
        // ここでは最終的に停止することを確認する。
        shutdown_tx.send(()).expect("shutdown signal");
        tokio::time::timeout(Duration::from_secs(20), finalizer)
            .await
            .expect("shutdown must not wait for the write lock to be released")
            .expect("finalizer must stop cleanly");

        release.send(()).unwrap();
        writer.await.unwrap();
    }
}

/// 認証時のユーザー登録 INSERT も write_lock を取得してから実行する。
#[tokio::test]
async fn test_auth_verify_write_waits_for_write_lock() {
    let (app, db) = setup_app_with_db().await;
    let body = verify_body("2000-01-01", "JP");

    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    // 後続の BAN 回帰アサーションでも app を使うため、spawn には clone を渡す。
    let spawn_app = app.clone();
    let mut verify_task = tokio::spawn(async move {
        spawn_app
            .oneshot(with_peer(
                Request::post("/auth/verify")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap()
    });
    tokio::task::yield_now().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut verify_task)
            .await
            .is_err(),
        "auth verify must wait for the in-flight write transaction"
    );

    release.send(()).unwrap();
    writer.await.unwrap();

    let response = tokio::time::timeout(Duration::from_secs(5), &mut verify_task)
        .await
        .expect("auth verify must finish after the write transaction commits")
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // BAN 原子化の契约回归: BAN 済みユーザーが 403 で拒否されることを確認する。
    // この顺序では事前 ensure_user_not_banned が先に拒否するため、write tx 内再読
    // （auth_verify の BAN 原子化）そのものは别途コードレビューで担保する。
    // 新規 test 関数は追加せず、既存の auth_verify テスト内にアサーションを追加する。
    let banned_hash = sha256_hex(b"2000-01-01:JP");
    db.execute(
        "INSERT INTO users (user_hash, is_banned) VALUES (?, TRUE) \
         ON CONFLICT(user_hash) DO UPDATE SET is_banned = TRUE, ban_until = NULL",
        [banned_hash],
    )
    .await
    .unwrap();
    let banned_response = app
        .oneshot(with_peer(
            Request::post("/auth/verify")
                .header("content-type", "application/json")
                .body(Body::from(verify_body("2000-01-01", "JP")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(banned_response.status(), StatusCode::FORBIDDEN);
    let banned_body = to_bytes(banned_response.into_body(), 4096).await.unwrap();
    assert!(String::from_utf8_lossy(&banned_body).contains("User is banned"));
}

/// `/auth/verify` の再認証で in-memory の失効閾値を消しても DB に残ると、
/// 再起動後に refresh が塞がる。OIDC callback と同じ順序で
/// `delete_superseded_revocation` を呼ぶことを担保する回帰テスト。
/// mutation で DB 削除を外すと refresh が 401 になり失敗する。
#[tokio::test]
async fn test_auth_verify_clears_db_revocation_before_restart() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    // public_key_der 無しのモック認証では user_hash = sha256("birth_date:country_code")。
    let birth_date = "2000-01-01";
    let country_code = "JP";
    let sub = sha256_hex(format!("{birth_date}:{country_code}").as_bytes());
    let old_threshold = chrono::Utc::now().timestamp() as usize;

    // back-channel logout 相当: 閾値を DB と in-memory の両方へ記録する。
    db.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)",
        (sub.clone(), old_threshold as i64),
    )
    .await
    .unwrap();
    let revoked_subs_before: Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
        Arc::new(std::sync::Mutex::new(
            [(sub.clone(), old_threshold)].into_iter().collect(),
        ));
    let state = Arc::new(AppState {
        db: Arc::clone(&db),
        read_db: crate::ReadDbPool::single_shared(Arc::clone(&db)),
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
        revoked_subs_before: Arc::clone(&revoked_subs_before),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![HeaderValue::from_static("http://localhost:8080")],
    });

    // 再認証: 新しい iat を発行し、メモリの旧閾値を remove する。
    let request = VerifyRequest {
        presentation_token: "mock_token".to_string(),
        nonce: Some(crate::issue_mock_nonce_for_test()),
        public_key_der: None,
        birth_date: Some(birth_date.to_string()),
        country_code: Some(country_code.to_string()),
        proof_of_possession: None,
        verified_claims: None,
    };
    let verified = crate::auth_verify(State(Arc::clone(&state)), Json(request))
        .await
        .unwrap();
    assert!(verified.authorized);
    assert!(revoked_subs_before.lock().unwrap().is_empty());

    // 再起動後を模し、再認証で発行した未使用の refresh token を用意する。
    // refresh の失効判定は in-memory ではなく DB を見るため、DB 削除漏れは 401 になる。
    let refresh_token = "post_reauthentication_refresh_token";
    let hash = hex::encode(Sha2Sha256::digest(refresh_token.as_bytes()));
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES (?, ?, ?, ?)",
        (
            hash,
            sub.clone(),
            "family".to_string(),
            (chrono::Utc::now() + chrono::Duration::days(30)).to_rfc3339(),
        ),
    )
    .await
    .unwrap();

    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("refresh_token={refresh_token}")).unwrap(),
    );
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("http://localhost:8080"),
    );
    let response = crate::oidc::refresh(State(Arc::clone(&state)), headers)
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "re-authentication must clear the DB threshold so refresh survives a restart"
    );

    let mut rows = db
        .query("SELECT 1 FROM revoked_subs WHERE sub = ?", [sub])
        .await
        .unwrap();
    assert!(
        rows.next().await.unwrap().is_none(),
        "stale revocation threshold must be deleted from DB too"
    );
}

/// 起動時の write_lock 待ちに上限があり、ビジーでも warn を出して
/// 起動処理（周期ループへの移行）を続行することを検証する。
/// mutation で上限を None（無期限）に戻すと 5 秒の timeout で失敗する。
#[tokio::test]
async fn test_startup_lock_wait_is_bounded_and_startup_continues() {
    assert_eq!(
        crate::STARTUP_LOCK_WAIT,
        Duration::from_secs(30),
        "production startup lock wait must be capped"
    );

    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('owner')", ())
        .await
        .unwrap();
    // ロックが空けば周期 tick で削除される期限切れトークン。
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES ('startup-expired', 'u', 'f', '2000-01-01T00:00:00+00:00')",
        (),
    )
    .await
    .unwrap();

    // 起動中に write_lock を長保持するライター。
    let (started, release, writer) = spawn_lock_holding_writer(Arc::clone(&db));
    started.await.unwrap();

    let logs = LogMessages::default();
    let subscriber = tracing_subscriber::layer::SubscriberExt::with(
        tracing_subscriber::registry(),
        logs.clone(),
    );
    let _subscriber_guard = tracing::subscriber::set_default(subscriber);

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    let finalizer = tokio::spawn(crate::run_moderation_finalizer_with_startup_wait(
        Arc::clone(&db),
        None,
        Duration::from_millis(100),
        Duration::from_millis(300), // テスト用の短い上限
        shutdown_rx,
        Arc::new(crate::Metrics::default()),
        None,
    ));

    // 4 つの起動時回収すべてが上限で打ち切られ、warn が出ること。
    // 本番上限の 30 秒を待つようなら 5 秒の timeout で失敗する。
    tokio::time::timeout(Duration::from_secs(5), async {
        while !logs.contains("Moderation finalization skipped on startup: write lock is busy") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("startup lock waits must be aborted at the configured limit");
    assert!(
        logs.contains("Refresh token purge skipped on startup: write lock is busy"),
        "startup purge timeout must emit a busy warning"
    );

    // ロックを解放すると周期ループへ進み、保留だった回収が走る。
    release.send(()).unwrap();
    writer.await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !logs.contains_exact("Purged 1 expired refresh token(s)") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("finalizer must continue to periodic ticks after startup lock timeout");

    shutdown_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), finalizer)
        .await
        .expect("finalizer must stop cleanly")
        .expect("finalizer task must not panic");
}

/// 周期 finalize はロック取得後に SELECT/COMMIT をタイムアウトなしで
/// 件数分すべて完了させることを検証する。
///
/// ライターは起動時刻からの固定 sleep を使わず、finalize が write_lock 待ちへ
/// 入ったことをメトリクスとログで同期してからチャネルで解放される。完了条件は
/// ログ文字列ではなく DB の `concluded_at` 更新件数で判定する。
/// mutation でロック取得＋SQL 全体を PURGE_LOCK_WAIT で包む旧実装に戻すと、
/// 待ちの期限直前に解放された残り予算では SQL が中途中断され全件完了できない。
#[tokio::test]
async fn test_periodic_finalize_completes_all_reports_after_lock_acquired() {
    const REPORT_COUNT: usize = 10000;
    // PURGE_LOCK_WAIT(2s) の期限直前に解放するための残り予算。
    // 起動時刻ではなく「finalize がロック待ちへ入った時点」から計測する。
    const RELEASE_MARGIN: Duration = Duration::from_millis(1800);

    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;
    db.execute("INSERT INTO users (user_hash) VALUES ('owner')", ())
        .await
        .unwrap();
    db.execute(
        &format!(
            "INSERT INTO contents (cid, type, owner_hash, checksum, status)
             SELECT 'QmBulk' || printf('%05d', x), 'Novel', 'owner', 'abc', 'Reported'
             FROM (WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < {REPORT_COUNT}) SELECT x FROM cnt)"
        ),
        (),
    )
    .await
    .unwrap();
    db.execute(
        &format!(
            "INSERT INTO reports (report_id, target_cid, reason, deadline_at)
             SELECT x, 'QmBulk' || printf('%05d', x), 'bulk', datetime('now', '-1 day')
             FROM (WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < {REPORT_COUNT}) SELECT x FROM cnt)"
        ),
        (),
    )
    .await
    .unwrap();

    let logs = LogMessages::default();
    let subscriber = tracing_subscriber::layer::SubscriberExt::with(
        tracing_subscriber::registry(),
        logs.clone(),
    );
    let _subscriber_guard = tracing::subscriber::set_default(subscriber);

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(());
    let metrics = Arc::new(crate::Metrics::default());

    // ライターは固定 sleep ではなく、テストが同期チャネルで送る解放通知を待つ。
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let db_writer = Arc::clone(&db);
    let writer = tokio::spawn(async move {
        let guard = crate::write_lock(&db_writer)
            .await
            .unwrap()
            .lock_owned()
            .await;
        started_tx.send(()).unwrap();
        release_rx.await.unwrap();
        drop(guard);
    });
    started_rx.await.unwrap();

    let finalizer = tokio::spawn(crate::run_moderation_finalizer_with_startup_wait(
        Arc::clone(&db),
        None,
        Duration::from_millis(50),
        Duration::from_millis(100), // 起動時 finalize はビジーでスキップさせる
        shutdown_rx,
        Arc::clone(&metrics),
        None,
    ));

    // 起動時回収（purge 3 件 + finalize 1 件）が上限で打ち切られた時点を同期点にする。
    tokio::time::timeout(Duration::from_secs(5), async {
        while !logs.contains("Moderation finalization skipped on startup: write lock is busy") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("startup cleanup must skip while the writer holds the lock");
    let lock_busy_after_startup = metrics.finalizer_lock_busy.load(Ordering::Relaxed);

    // 周期 purge 3 件がそれぞれ PURGE_LOCK_WAIT でスキップした直後に、
    // 周期 finalize が同じ write_lock の待ちへ入る。
    tokio::time::timeout(Duration::from_secs(12), async {
        while metrics.finalizer_lock_busy.load(Ordering::Relaxed) < lock_busy_after_startup + 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("periodic purges must skip before finalize waits for the lock");
    // finalize が待ちキューへ入るのを確実にしてから、期限直前までロックを保持する。
    tokio::task::yield_now().await;
    tokio::time::sleep(RELEASE_MARGIN).await;
    release_tx.send(()).unwrap();

    // 完了条件はログではなく DB の concluded_at 更新件数。
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let mut rows = db
                .query(
                    "SELECT COUNT(*) FROM reports WHERE concluded_at IS NOT NULL",
                    (),
                )
                .await
                .unwrap();
            let concluded: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
            if concluded == REPORT_COUNT as i64 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("periodic finalize must conclude every due report after acquiring the lock");

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM reports WHERE concluded_at IS NULL",
            (),
        )
        .await
        .unwrap();
    let pending: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(pending, 0, "all due reports must be concluded in one tick");
    assert!(
        !logs.contains("Moderation finalization skipped: write lock is busy"),
        "finalize must acquire the lock and run SQL, not skip it"
    );

    shutdown_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), finalizer)
        .await
        .expect("finalizer must stop cleanly")
        .expect("finalizer task must not panic");
    writer.await.unwrap();
}

/// ADR-0013 P4 item10: write_lock の識別子が接続ポインタではなく canonicalize 済み DB パスであること。
#[tokio::test]
async fn test_write_lock_key_uses_canonical_db_path() {
    let dir = std::env::temp_dir();
    let file_name = format!("dsh-write-lock-{}.db", uuid::Uuid::new_v4());
    let file = dir.join(&file_name);
    let plain = file.to_string_lossy().into_owned();
    // `./` を挟んだ別表記でも canonicalize 後は同じキーになる。
    let dotted = format!("{}/./{}", dir.to_string_lossy(), file_name);
    let db_a = Builder::new_local(plain)
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    let db_b = Builder::new_local(dotted)
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();

    let lock_a = crate::write_lock(&db_a).await.unwrap();
    let lock_b = crate::write_lock(&db_b).await.unwrap();
    assert!(
        Arc::ptr_eq(&lock_a, &lock_b),
        "two connections to the same canonical DB path must share one write lock"
    );

    // 接続破棄相当の回収後は古い Arc と別のロックが作られる。
    crate::reclaim_db_write_lock(&db_a);
    crate::reclaim_db_write_lock(&db_b);
    let recreated = crate::write_lock(&db_a).await.unwrap();
    assert!(
        !Arc::ptr_eq(&lock_a, &recreated),
        "reclaimed lock entry must not be reused"
    );

    crate::reclaim_db_write_lock(&db_a);
    drop(lock_a);
    drop(lock_b);
    drop(recreated);
    drop(db_a);
    drop(db_b);
    let _ = std::fs::remove_file(&file);
}
