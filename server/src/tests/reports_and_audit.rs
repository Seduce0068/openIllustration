use super::*;

// ---------------------------------------------------------------------------
// R5-04: GET /mod/reports（通報理由の要約化）
// ---------------------------------------------------------------------------

/// 認証付き一覧は要約を返し、DB の全文や末尾センチネルを漏らさない。
#[tokio::test]
async fn list_reports_returns_summarized_reason() {
    let (app, db) = setup_app_with_db().await;
    db.execute(
        "UPDATE contents SET status = 'Reported' WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g'",
        (),
    )
    .await
    .unwrap();

    let full_reason = format!(
        "SENTINEL_HEAD user@example.com {} _TAIL_SENTINEL",
        "x".repeat(130)
    );
    db.execute(
        "INSERT INTO reports (report_id, target_cid, reason) VALUES (1, 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g', ?)",
        [full_reason.clone()],
    )
    .await
    .unwrap();

    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let response = app
        .oneshot(with_peer(
            Request::get("/mod/reports")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains(&full_reason), "全文が漏れた: {text}");
    assert!(
        !text.contains("_TAIL_SENTINEL"),
        "末尾センチネルが漏れた: {text}"
    );

    let items: Vec<crate::ReportResponse> = serde_json::from_slice(&body).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].reason, common::summarize_reason(&full_reason));
    assert_eq!(items[0].reason.chars().count(), 120);
    assert!(items[0].reason.ends_with('…'));
    assert!(items[0].reason.contains("[redacted]"));
    assert!(!items[0].reason.contains("example.com"));

    // 要約はレスポンスだけに適用され、DB には全文が残る（監査エクスポート用）。
    let mut rows = db
        .query("SELECT reason FROM reports WHERE report_id = 1", ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    assert_eq!(row.get::<String>(0).unwrap(), full_reason);
}

/// GET /content/{cid}/audit の reason は要約化し、ハッシュ検証用の entry_hash は
/// DB の生 reason から計算された値をそのまま返す（表示のみマスク）。
#[tokio::test]
async fn test_get_content_audit_masks_reason_but_preserves_entry_hash() {
    let (app, db) = setup_app_with_db().await;
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g";
    let raw_reason = "contact user@example.com https://example.com/a code 1234";
    let previous_log_hash = "GENESIS_HASH";

    let entry = common::AuditLogEntry {
        log_id: None,
        cid: cid.to_string(),
        old_status: "Approved".to_string(),
        new_status: "Reported".to_string(),
        changed_by: "reporter".to_string(),
        reason: raw_reason.to_string(),
        previous_log_hash: previous_log_hash.to_string(),
    };
    let expected_hash = entry.calculate_hash_v2();
    db.execute(
        "INSERT INTO content_audit_log
             (cid, old_status, new_status, changed_by, reason, previous_log_hash, entry_hash)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        (
            cid,
            "Approved",
            "Reported",
            "reporter",
            raw_reason,
            previous_log_hash,
            expected_hash.clone(),
        ),
    )
    .await
    .unwrap();

    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let response = app
        .oneshot(with_peer(
            Request::get(format!("/content/{cid}/audit"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains(raw_reason), "全文が漏れた: {text}");
    assert!(
        !text.contains("user@example.com"),
        "メールアドレスが漏れた: {text}"
    );
    assert!(!text.contains("example.com"), "URL が漏れた: {text}");
    assert!(!text.contains("1234"), "4 桁数字が漏れた: {text}");

    let logs: Vec<crate::AuditLogResponse> = serde_json::from_slice(&body).unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(
        logs[0].reason.as_deref(),
        Some(common::summarize_reason(raw_reason).as_str()),
        "レスポンスは summarize_reason の結果であること"
    );
    assert!(
        logs[0]
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("[redacted]"))
    );

    // レスポンスの entry_hash はマスク影響を受けず、生 reason から再計算した値と一致する。
    assert_eq!(logs[0].entry_hash, expected_hash);
    let mut rows = db
        .query("SELECT reason, entry_hash FROM content_audit_log", ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let stored_raw: String = row.get(0).unwrap();
    let stored_hash: String = row.get(1).unwrap();
    assert_eq!(stored_raw, raw_reason, "DB には全文が残ること");
    let verify_entry = common::AuditLogEntry {
        reason: stored_raw,
        ..entry
    };
    assert_eq!(verify_entry.calculate_hash_v2(), stored_hash);
    assert_eq!(stored_hash, logs[0].entry_hash);
}

/// content_audit_log の NULL 許容列（cid / old_status / new_status / changed_by /
/// reason / previous_log_hash）が `Option<String>` として読め、NULL 行でも
/// 共通ロジックによる監査連鎖検証が完了することの回帰。
/// sign_audit_export / verify_audit_log の実 CLI ではなく共通ロジック経由で確認する。
#[tokio::test]
async fn test_content_audit_nullable_columns_read_as_option_and_verify() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    init_schema(&db).await;

    // entry_hash は NOT NULL なので 64 hex を与え、それ以外の 6 列はすべて NULL にする。
    db.execute(
        "INSERT INTO content_audit_log
             (log_id, cid, old_status, new_status, changed_by, reason, previous_log_hash, entry_hash)
         VALUES (1, NULL, NULL, NULL, NULL, NULL, NULL,
                 '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef')",
        (),
    )
    .await
    .unwrap();

    let mut rows = db
        .query(
            "SELECT cid, old_status, new_status, changed_by, reason, previous_log_hash, entry_hash
             FROM content_audit_log ORDER BY log_id",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();

    // NULL 列は Option<String> として読め、すべて None になる（読み取り側の回帰オラクル）。
    let cid: Option<String> = row.get(0).unwrap();
    let old_status: Option<String> = row.get(1).unwrap();
    let new_status: Option<String> = row.get(2).unwrap();
    let changed_by: Option<String> = row.get(3).unwrap();
    let reason: Option<String> = row.get(4).unwrap();
    let previous_log_hash: Option<String> = row.get(5).unwrap();
    assert!(cid.is_none());
    assert!(old_status.is_none());
    assert!(new_status.is_none());
    assert!(changed_by.is_none());
    assert!(reason.is_none());
    assert!(previous_log_hash.is_none());

    // 共通ロジックへは未設定を空文字として渡し、NULL 行でも検証が完了することを確認する。
    let entry = common::AuditLogEntry {
        log_id: Some(1),
        cid: cid.unwrap_or_default(),
        old_status: old_status.unwrap_or_default(),
        new_status: new_status.unwrap_or_default(),
        changed_by: changed_by.unwrap_or_default(),
        reason: reason.unwrap_or_default(),
        previous_log_hash: previous_log_hash.unwrap_or_default(),
    };
    assert_eq!(entry.calculate_hash().len(), 64);
    assert_eq!(entry.calculate_hash_v2().len(), 64);

    let stored_entry_hash: String = row.get(6).unwrap();
    let digest = common::compute_audit_chain_digest(&[(1, stored_entry_hash)]).unwrap();
    assert_eq!(digest.count, 1);
    assert_eq!(digest.first_log_id, Some(1));
    assert_eq!(digest.last_log_id, Some(1));
    assert_eq!(digest.root_hash.len(), 64);
}

/// 未認証の GET /mod/reports は従来どおり 401。
#[tokio::test]
async fn list_reports_requires_auth() {
    let app = setup_app().await;
    let response = app
        .oneshot(with_peer(
            Request::get("/mod/reports").body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// Reported コンテンツのみ、新着順で返る（既存契約の維持確認）。
#[tokio::test]
async fn list_reports_filters_reported_and_orders_newest_first() {
    let (app, db) = setup_app_with_db().await;
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
         VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111X', 'Illustration', 'test_user', 'mock_checksum', 'Approved')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "UPDATE contents SET status = 'Reported' WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g'",
        (),
    )
    .await
    .unwrap();
    for (id, cid, reason, created_at) in [
        (
            1,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
            "old reason",
            "2026-01-01 00:00:00",
        ),
        (
            2,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111X",
            "should not appear",
            "2026-01-02 00:00:00",
        ),
        (
            3,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
            "new reason",
            "2026-01-03 00:00:00",
        ),
    ] {
        db.execute(
            "INSERT INTO reports (report_id, target_cid, reason, created_at)
             VALUES (?, ?, ?, ?)",
            (id, cid, reason, created_at),
        )
        .await
        .unwrap();
    }

    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let response = app
        .oneshot(with_peer(
            Request::get("/mod/reports")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let items: Vec<crate::ReportResponse> = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        items.iter().map(|item| item.report_id).collect::<Vec<_>>(),
        vec![3, 1]
    );
    assert_eq!(items[0].reason, "new reason");
    assert_eq!(items[1].reason, "old reason");
}

/// R2: GET /mod/reports は MAX_REPORT_LIST 件で切り、全行 Vec 化を防ぐ。
/// SQL の LIMIT を外すと 501 件返ってこのテストが失敗するため、mutation 検出にもなる。
#[tokio::test]
async fn list_reports_caps_at_max_report_list() {
    assert_eq!(crate::MAX_REPORT_LIST, 500);
    let (app, db) = setup_app_with_db().await;
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g";
    db.execute(
        "UPDATE contents SET status = 'Reported' WHERE cid = ?",
        [cid.to_string()],
    )
    .await
    .unwrap();

    // 上限 + 1 件投入。created_at は id と単調増加させ、newest-first も検証する。
    let tx = db.transaction().await.unwrap();
    for id in 1..=crate::MAX_REPORT_LIST + 1 {
        let created_at = format!("2026-01-01 00:{:02}:{:02}", id / 60, id % 60);
        tx.execute(
            "INSERT INTO reports (report_id, target_cid, reason, created_at)
             VALUES (?, ?, ?, ?)",
            libsql::params![id, cid.to_string(), format!("reason {id}"), created_at],
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let response = app
        .oneshot(with_peer(
            Request::get("/mod/reports")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let items: Vec<crate::ReportResponse> = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        items.len(),
        crate::MAX_REPORT_LIST as usize,
        "LIMIT が効かず全件返っている"
    );
    // 接続順・レスポンス順（newest first）は従来どおり維持。
    // 501 件投入して 500 件返るため、先頭は最新の 501、末尾は 2 になる。
    assert_eq!(items.first().unwrap().report_id, crate::MAX_REPORT_LIST + 1);
    assert_eq!(
        items[0].reason,
        format!("reason {}", crate::MAX_REPORT_LIST + 1)
    );
}

/// R2: GET /content/{cid}/audit は MAX_AUDIT_LIST 件で切り、全行 Vec 化を防ぐ。
/// 既存の entry_hash / previous_log_hash 連鎖検証（test_audit_log_chain_integrity 等）は
/// DB を直接読むため、この LIMIT 追加の影響を受けず壊れない。
#[tokio::test]
async fn get_content_audit_caps_at_max_audit_list() {
    assert_eq!(crate::MAX_AUDIT_LIST, 500);
    let (app, db) = setup_app_with_db().await;
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g";

    let tx = db.transaction().await.unwrap();
    for id in 1..=crate::MAX_AUDIT_LIST + 1 {
        tx.execute(
            "INSERT INTO content_audit_log
                 (log_id, cid, old_status, new_status, changed_by, reason, entry_hash)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            libsql::params![
                id,
                cid.to_string(),
                "Approved".to_string(),
                "Reported".to_string(),
                "reporter".to_string(),
                format!("reason {id}"),
                format!("{id:064x}"),
            ],
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let response = app
        .oneshot(with_peer(
            Request::get(format!("/content/{cid}/audit"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let logs: Vec<crate::AuditLogResponse> = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        logs.len(),
        crate::MAX_AUDIT_LIST as usize,
        "LIMIT が効かず全件返っている"
    );
    // 最新 MAX_AUDIT_LIST 件を新しい順（log_id DESC）で返す。
    // 501 件投入したため最古の log_id 1 は切り捨てられ、2〜501 が返る。
    assert_eq!(logs.first().unwrap().log_id, crate::MAX_AUDIT_LIST + 1);
    assert_eq!(logs.last().unwrap().log_id, 2);
    // 全体が降順（新しい順）であること。ORDER BY を ASC に戻すと失敗する。
    let ids: Vec<i64> = logs.iter().map(|log| log.log_id).collect();
    let expected: Vec<i64> = (2..=crate::MAX_AUDIT_LIST + 1).rev().collect();
    assert_eq!(ids, expected, "最新 500 件が新しい順に返ること");
}

/// 監査: 再認証時の revoked_subs 削除レース回帰テスト。
///
/// callback はメモリの古い閾値を remove した後、
/// `DELETE FROM revoked_subs WHERE sub = ? AND revoked_at <= old` を実行する。
/// その間に back-channel logout が新しい閾値で UPSERT しても直近の失効が消えないこと、
/// および `revoked_at <= old` 条件を外すと新しい閾値も消えること（mutation 対比）を確認する。
/// `sub` は PRIMARY KEY のため、同じ sub の行は常に 1 行だけである点に注意。
#[tokio::test]
async fn test_reauthentication_delete_keeps_newer_revocation_threshold() {
    let db = Arc::new(
        Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap(),
    );
    init_schema(&db).await;

    let old_threshold: i64 = 1_700_000_000;
    let new_threshold: i64 = old_threshold + 100;

    async fn seed(db: &libsql::Connection, sub: &str, old: i64, new: i64) {
        // 1. 古い閾値を永続化する。
        db.execute(
            "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)",
            (sub.to_string(), old),
        )
        .await
        .unwrap();
        // 2. レースを模擬: 削除の前に back-channel logout が新しい閾値を登録する。
        //    oidc::backchannel_logout と同じ UPSERT を使う。
        db.execute(
            "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)
             ON CONFLICT(sub) DO UPDATE SET revoked_at = excluded.revoked_at,
                 updated_at = CURRENT_TIMESTAMP",
            (sub.to_string(), new),
        )
        .await
        .unwrap();
    }

    // 本命ケース: callback が呼ぶ本番関数を使う（SQL をテスト内で複製しない）。
    seed(&db, "test_user", old_threshold, new_threshold).await;
    crate::oidc::delete_superseded_revocation(&db, "test_user", old_threshold)
        .await
        .unwrap();

    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = ?",
            ["test_user".to_string()],
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().expect(
        "newer revocation threshold must survive the re-authentication delete (race regression)",
    );
    let stored: i64 = row.get(0).unwrap();
    assert_eq!(
        stored, new_threshold,
        "the newer threshold registered during the race must not be overwritten"
    );
    assert!(rows.next().await.unwrap().is_none());

    // mutation 対比: 条件を `WHERE sub = ?` に変えると、新しい閾値も消えることを確認する。
    // これにより本命アサーションが `revoked_at <= old` 条件に依存していることを示す。
    // （oidc.rs は書き込み禁止のため、SQL 条件の一時変更は親が別途実施する。）
    seed(&db, "mutation_control", old_threshold, new_threshold).await;
    db.execute(
        "DELETE FROM revoked_subs WHERE sub = ?",
        ["mutation_control".to_string()],
    )
    .await
    .unwrap();
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM revoked_subs WHERE sub = ?",
            ["mutation_control".to_string()],
        )
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 0,
        "control: without the revoked_at condition the newer threshold is deleted"
    );
}
