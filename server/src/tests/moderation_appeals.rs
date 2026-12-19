use super::*;

// ---- ADR-0004: 期限ベース確定・定足数・異議・投票資格 ----

/// 定足数は単一定数へ集約され、値は従来どおり 3（同数 Rejected ルールは不変）。
#[test]
fn test_quorum_votes_constant() {
    assert_eq!(crate::QUORUM_VOTES, 3);
}

/// 認証済み運用者（sub=operator）で finalize エンドポイントを呼ぶ
async fn send_finalize(app: &Router, report_id: i64) -> StatusCode {
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post(format!("/mod/reports/{report_id}/finalize"))
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "operator").await
                    ),
                )
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    response.status()
}

/// 認証済みで通報を送る
async fn send_report(app: &Router, cid: &str, reason: &str, sub: &str) -> StatusCode {
    let body = json!({
        "report_id": 0,
        "target_cid": cid,
        "reason": reason,
        "status": "Pending"
    });
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/mod/report")
                .header("content-type", "application/json")
                .header(
                    "Authorization",
                    format!("Bearer {}", generate_token(TEST_JWT_SECRET, sub).await),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    response.status()
}

#[tokio::test]
async fn test_finalize_is_noop_before_deadline() {
    let (app, db) = setup_mod_app_with_operators(&["operator"]).await;
    assert_eq!(send_finalize(&app, 1).await, StatusCode::OK);

    let mut rows = db
        .query("SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'", ())
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status, "Reported",
        "finalize must not conclude before the deadline"
    );

    expire_report(&db, 1).await;

    // 手動 finalize は HTTP ハンドラのみ運用者限定。未登録 sub は 403 となり、
    // 期限到達後でも通報を確定できない（自動確定はスケジューラの別経路）。
    let forbidden = app
        .clone()
        .oneshot(with_peer(
            Request::post("/mod/reports/1/finalize")
                .header(
                    "Authorization",
                    format!(
                        "Bearer {}",
                        generate_token(TEST_JWT_SECRET, "unregistered").await
                    ),
                )
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    let mut rows = db
        .query("SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'", ())
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status, "Reported",
        "unregistered sub must not conclude an expired report"
    );

    assert_eq!(send_finalize(&app, 1).await, StatusCode::OK);

    let mut rows = db
        .query("SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'", ())
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status, "Approved",
        "zero votes must dismiss the report and restore content"
    );
}

#[tokio::test]
async fn test_quorum_not_met_restores_approved_with_audit_reason() {
    let (app, db) = setup_mod_app().await;
    for _ in 0..2 {
        let (juror, key) = insert_juror(&db).await;
        assert_eq!(
            send_signed_vote(&app, 1, "Reject", &juror, &key).await,
            StatusCode::OK
        );
    }
    force_conclude(&db, 1).await;

    let mut rows = db
        .query("SELECT status FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'", ())
        .await
        .unwrap();
    let status: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        status, "Approved",
        "quorum-not-met reports must restore content"
    );

    let mut rows = db
        .query(
            "SELECT reason FROM content_audit_log WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T' ORDER BY log_id DESC LIMIT 1",
            (),
        )
        .await
        .unwrap();
    let reason: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert!(
        reason.contains("quorum not met"),
        "audit must record the dismissal reason: {reason}"
    );

    let mut rows = db
        .query("SELECT concluded_at FROM reports WHERE report_id = 1", ())
        .await
        .unwrap();
    let concluded: Option<String> = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert!(concluded.is_some(), "concluded_at must be recorded");
}

#[tokio::test]
async fn test_vote_after_deadline_rejected() {
    let (app, db) = setup_mod_app().await;
    let (juror, key) = insert_juror(&db).await;
    assert_eq!(
        send_signed_vote(&app, 1, "Reject", &juror, &key).await,
        StatusCode::OK
    );

    expire_report(&db, 1).await;
    let (late_juror, late_key) = insert_juror(&db).await;
    assert_eq!(
        send_signed_vote(&app, 1, "Reject", &late_juror, &late_key).await,
        StatusCode::BAD_REQUEST,
        "votes after the deadline must be rejected"
    );

    let mut rows = db
        .query("SELECT COUNT(*) FROM votes WHERE report_id = 1", ())
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1, "the late vote must not be recorded");
}

#[tokio::test]
async fn test_content_owner_cannot_vote() {
    let (app, db) = setup_mod_app().await;
    let mut rng = TestRng::new();
    let owner_key = PrivateKey::new(&mut rng, 2048).unwrap();
    let public_der = owner_key
        .to_public_key()
        .to_public_key_der()
        .unwrap()
        .to_vec();
    db.execute(
        "UPDATE users SET public_key_der = ? WHERE user_hash = 'owner'",
        [public_der],
    )
    .await
    .unwrap();

    assert_eq!(
        send_signed_vote(&app, 1, "Reject", "owner", &owner_key).await,
        StatusCode::BAD_REQUEST,
        "the content submitter must not be allowed to vote"
    );
    let mut rows = db
        .query("SELECT COUNT(*) FROM votes WHERE report_id = 1", ())
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 0, "the owner's vote must not be recorded");
}

#[tokio::test]
async fn test_banned_juror_cannot_vote() {
    let (app, db) = setup_mod_app().await;
    let (juror, key) = insert_juror(&db).await;
    db.execute(
        "UPDATE users SET is_banned = TRUE WHERE user_hash = ?",
        [juror.clone()],
    )
    .await
    .unwrap();

    assert_eq!(
        send_signed_vote(&app, 1, "Reject", &juror, &key).await,
        StatusCode::FORBIDDEN,
        "banned users must not be allowed to vote"
    );
    let mut rows = db
        .query("SELECT COUNT(*) FROM votes WHERE report_id = 1", ())
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 0, "the banned juror's vote must not be recorded");
}

#[tokio::test]
async fn test_appeal_within_30_days_creates_new_report() {
    let (app, db) = setup_mod_app().await;
    for _ in 0..3 {
        let (juror, key) = insert_juror(&db).await;
        assert_eq!(
            send_signed_vote(&app, 1, "Reject", &juror, &key).await,
            StatusCode::OK
        );
    }
    force_conclude(&db, 1).await;

    assert_eq!(
        send_report(
            &app,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T",
            "Appeal: new evidence",
            // R2-AUTHZ: 異議は元通報者またはコンテンツ所有者のみ。
            // 本フィクスチャのコンテンツ所有者は "owner" なのでその sub で申し立てる。
            "owner"
        )
        .await,
        StatusCode::OK,
        "a re-report within 30 days must be accepted as an appeal"
    );

    let mut rows = db
        .query(
            "SELECT appeal_of, concluded_at FROM reports ORDER BY report_id",
            (),
        )
        .await
        .unwrap();
    let first = rows.next().await.unwrap().unwrap();
    let first_concluded: Option<String> = first.get(1).unwrap();
    assert!(
        first_concluded.is_some(),
        "original conclusion must be preserved"
    );
    let second = rows.next().await.unwrap().unwrap();
    let appeal_of: Option<i64> = second.get(0).unwrap();
    assert_eq!(
        appeal_of,
        Some(1),
        "the new report must link to the original"
    );

    let mut rows = db
        .query(
            "SELECT reason FROM content_audit_log WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T' ORDER BY log_id DESC LIMIT 1",
            (),
        )
        .await
        .unwrap();
    let reason: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert!(
        reason.contains("appeal"),
        "audit must record the appeal: {reason}"
    );
}

/// R2-AUTHZ: 元通報者でもコンテンツ所有者でもない主体の異議は 403 で拒否する。
#[tokio::test]
async fn test_appeal_by_unauthorized_user_is_forbidden() {
    let (app, db) = setup_mod_app().await;
    for _ in 0..3 {
        let (juror, key) = insert_juror(&db).await;
        assert_eq!(
            send_signed_vote(&app, 1, "Reject", &juror, &key).await,
            StatusCode::OK
        );
    }
    force_conclude(&db, 1).await;

    assert_eq!(
        send_report(
            &app,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T",
            "Appeal by a stranger",
            "stranger"
        )
        .await,
        StatusCode::FORBIDDEN,
        "only the original reporter or content owner may appeal"
    );

    let mut rows = db.query("SELECT COUNT(*) FROM reports", ()).await.unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1, "a rejected appeal must not create a report row");
}

/// R2-AUTHZ: 同一 CID の異議は 30 日以内に 1 回までとする。
#[tokio::test]
async fn test_second_appeal_within_30_days_is_rejected() {
    let (app, db) = setup_mod_app().await;
    // report 1 を確定させる。
    for _ in 0..3 {
        let (juror, key) = insert_juror(&db).await;
        assert_eq!(
            send_signed_vote(&app, 1, "Reject", &juror, &key).await,
            StatusCode::OK
        );
    }
    force_conclude(&db, 1).await;

    // 1 回目の異議（所有者による申し立て）は受理される。
    assert_eq!(
        send_report(
            &app,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T",
            "First appeal",
            "owner"
        )
        .await,
        StatusCode::OK
    );

    // 異議（report 2）を確定させ、再度の異議を試みる。
    for _ in 0..3 {
        let (juror, key) = insert_juror(&db).await;
        assert_eq!(
            send_signed_vote(&app, 2, "Reject", &juror, &key).await,
            StatusCode::OK
        );
    }
    force_conclude(&db, 2).await;

    assert_eq!(
        send_report(
            &app,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T",
            "Second appeal",
            "owner"
        )
        .await,
        StatusCode::FORBIDDEN,
        "a second appeal for the same CID within 30 days must be rejected"
    );

    let mut rows = db.query("SELECT COUNT(*) FROM reports", ()).await.unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 2,
        "the cooled-down appeal must not create a report row"
    );
}

#[tokio::test]
async fn test_report_after_appeal_window_is_not_an_appeal() {
    let (app, db) = setup_mod_app().await;
    db.execute(
        "UPDATE reports SET concluded_at = datetime('now', '-31 days') WHERE report_id = 1",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "UPDATE contents SET status = 'Rejected' WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T'",
        (),
    )
    .await
    .unwrap();

    assert_eq!(
        send_report(
            &app,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111T",
            "Fresh report",
            "reporter"
        )
        .await,
        StatusCode::OK
    );
    let mut rows = db
        .query(
            "SELECT appeal_of FROM reports ORDER BY report_id DESC LIMIT 1",
            (),
        )
        .await
        .unwrap();
    let appeal_of: Option<i64> = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(appeal_of, None, "re-reports after 30 days are not appeals");
}

// ---- ADR-0004: デプロイごとの運用者と監査 ----

#[test]
fn test_moderation_operators_parser() {
    let parsed = crate::moderation_operators(Some(" alice , bob ,, alice , "));
    assert_eq!(parsed.len(), 2);
    assert!(parsed.contains("alice"));
    assert!(parsed.contains("bob"));
    assert!(crate::moderation_operators(None).is_empty());
    assert!(crate::moderation_operators(Some(" , , ")).is_empty());
}
