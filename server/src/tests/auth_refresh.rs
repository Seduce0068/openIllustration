use super::*;

// ---- リフレッシュトークンのローテーションと盗用検知 ----

/// expires_at は文字列ではなく RFC3339 の時刻として比較する。
/// 小数秒の桁数や `Z` / `+00:00` の違いで辞書順が逆転しても誤判定しないこと。
#[test]
fn test_refresh_token_expired_parses_rfc3339() {
    fn at(value: &str) -> chrono::DateTime<chrono::Utc> {
        value.parse::<chrono::DateTime<chrono::Utc>>().unwrap()
    }

    // 同一時刻・小数秒表現違いでも <= により期限切れ（辞書順では "…00+00:00"
    // より "…00.000+00:00" が後に来るため、文字列比較なら誤って有効と判定される）。
    assert!(crate::oidc::refresh_token_expired(
        "2026-01-01T00:00:00.000+00:00",
        at("2026-01-01T00:00:00+00:00")
    ));

    // `Z` は数字より ASCII コードが大きいため辞書順が逆転する例。
    // 時刻としては 1ns 前なので期限切れが正しい。
    assert!(crate::oidc::refresh_token_expired(
        "2026-01-01T00:00:00.000Z",
        at("2026-01-01T00:00:00.000000001+00:00")
    ));

    // 小数秒を含む未来時刻は有効。境界より前（= まだ期限切れでない）も有効。
    assert!(!crate::oidc::refresh_token_expired(
        "2026-01-01T00:00:01.123456789+00:00",
        at("2026-01-01T00:00:00+00:00")
    ));
    assert!(!crate::oidc::refresh_token_expired(
        "2026-01-01T00:00:00.000000001+00:00",
        at("2026-01-01T00:00:00+00:00")
    ));

    // パースできない値は fail-closed（期限切れ扱い）。
    assert!(crate::oidc::refresh_token_expired(
        "not-a-rfc3339-date",
        at("2026-01-01T00:00:00+00:00")
    ));
    assert!(crate::oidc::refresh_token_expired(
        "",
        at("2026-01-01T00:00:00+00:00")
    ));
}

/// R2 契約: 発行処理は `parse_from_rfc3339` 可能な RFC3339 を `expires_at` へ書く。
///
/// migration 006 は `expires_at DATETIME` と宣言するが、SQLite の DATETIME は
/// 型 affinity であり、実際の格納値は `chrono::to_rfc3339()` の TEXT である。
/// マイグレーションの型宣言から SQL datetime 形式を推測してはならない。
/// マイグレーション自体は SHA-256 チェックサム保護のため編集しない。
#[tokio::test]
async fn test_issued_refresh_token_expires_at_is_rfc3339() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let (_body, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;
    let hash = hex::encode(Sha2Sha256::digest(refresh.as_bytes()));

    let mut rows = db
        .query(
            "SELECT expires_at FROM refresh_tokens WHERE token_hash = ?",
            [hash],
        )
        .await
        .unwrap();
    let row = rows
        .next()
        .await
        .unwrap()
        .expect("issued refresh token must be stored");
    let expires_at: String = row.get(0).unwrap();
    let parsed = chrono::DateTime::parse_from_rfc3339(&expires_at)
        .unwrap_or_else(|e| panic!("issued expires_at must be RFC3339: {expires_at}: {e}"));
    assert!(
        parsed.with_timezone(&chrono::Utc) > chrono::Utc::now(),
        "newly issued refresh token must not be expired"
    );
}

/// 期限切れの refresh token（小数秒付き）は /auth/refresh で拒否される。
#[tokio::test]
async fn test_refresh_rejects_expired_token_with_fractional_seconds() {
    let (app, _oidc, _mock, db) = setup_app_with_oidc().await;
    let token = "expired-fractional-token";
    let hash = hex::encode(Sha2Sha256::digest(token.as_bytes()));
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES (?, ?, ?, '2020-01-01T00:00:00.123456789+00:00')",
        (hash, "expired-user", "expired-family"),
    )
    .await
    .unwrap();

    let (status, _, body) = post_refresh(&app, token).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "an expired refresh token must be rejected: {body}"
    );
}

/// refresh_token Cookie が同一名で重複した場合は攻撃の兆候として 401 にする。
/// 旧 find_map の先勝ちだと攻撃者値が先に来たときに正規値へすり替えられる。
#[tokio::test]
async fn test_refresh_rejects_duplicate_refresh_cookies() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let (_login, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;

    const ATTACKER: &str = "attacker-controlled-refresh";

    // 単一ヘッダ内で同一名が重複。順序に関わらず 401 になることを検証する。
    for cookies in [
        format!("refresh_token={ATTACKER}; refresh_token={refresh}"),
        format!("refresh_token={refresh}; refresh_token={ATTACKER}"),
    ] {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::post("/auth/refresh")
                    .header(header::COOKIE, cookies.as_str())
                    .header(header::ORIGIN, "http://localhost:8080")
                    .body(Body::empty())
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(!text.contains(ATTACKER), "token 値をエコーしない: {text}");
        assert!(
            !text.contains(refresh.as_str()),
            "token 値をエコーしない: {text}"
        );
    }

    // 重複を拒否しただけなので正規トークンは未消費のまま、通常どおり成功する。
    let (status, _, _) = post_refresh(&app, &refresh).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "重複拒否で正規トークンは消費されない"
    );
}

/// refresh_token Cookie が別々の Cookie ヘッダに分かれて重複しても 401 にする。
/// 旧コードは headers.get() で先頭ヘッダしか見ていなかった。
#[tokio::test]
async fn test_refresh_rejects_duplicate_refresh_cookie_headers() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let (_login, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;

    // 正規値を先頭ヘッダ、攻撃者値を第2ヘッダに置く。旧コードは先頭のみを
    // 見て 200 になっていたが、全ヘッダを走査して 401 になることを検証する。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/refresh")
                .header(header::COOKIE, format!("refresh_token={refresh}"))
                .header(header::COOKIE, "refresh_token=attacker-controlled-refresh")
                .header(header::ORIGIN, "http://localhost:8080")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// R1-18: refresh Cookie の Path は /auth 配下全体を対象にする。
/// /auth/refresh 固定だと /auth/logout へ Cookie が送られず、
/// ログアウト時のリフレッシュファミリ失効が到達しない。
#[tokio::test]
async fn test_refresh_cookie_path_covers_logout() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    let (_login, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;

    // R2-REFRESH-ORIGIN: 許可外 Origin / cross-site は Cookie より先に 401。
    // どちらも拒否段階なので refresh トークンは消費されず、後の成功経路に影響しない。
    for (origin, fetch_site) in [
        ("https://evil.example.com", None),
        ("http://localhost:8080", Some("cross-site")),
    ] {
        let mut request = Request::post("/auth/refresh")
            .header(header::COOKIE, format!("refresh_token={refresh}"))
            .header(header::ORIGIN, origin);
        if let Some(site) = fetch_site {
            request = request.header("sec-fetch-site", site);
        }
        let response = app
            .clone()
            .oneshot(with_peer(
                request.body(Body::empty()).unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/refresh")
                .header(header::COOKIE, format!("refresh_token={refresh}"))
                .header(header::ORIGIN, "http://localhost:8080")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.contains("refresh_token="))
        .expect("refresh_token cookie must be set");
    assert!(
        cookie.contains("Path=/auth;"),
        "cookie must cover /auth/logout as well: {cookie}"
    );
    assert!(
        !cookie.contains("Path=/auth/refresh"),
        "cookie must not be scoped to /auth/refresh only: {cookie}"
    );
}

#[tokio::test]
async fn test_refresh_rotates_token_and_issues_new_session() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let (login, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;
    let sub = login["user_hash"].as_str().unwrap().to_string();

    let (status, new_refresh, body) = post_refresh(&app, &refresh).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authorized"], true);
    assert!(body["token"].as_str().is_some());
    assert!(
        !new_refresh.is_empty(),
        "a new refresh token must be issued"
    );
    assert_ne!(new_refresh, refresh, "the refresh token must be rotated");

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE sub = ? AND used_at IS NOT NULL",
            [sub],
        )
        .await
        .unwrap();
    let used: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(used, 1, "the presented refresh token must be consumed");

    // 原子回転: 提示した旧トークンは消費済み、新トークンは未使用で登録される。
    let old_hash = hex::encode(Sha2Sha256::digest(refresh.as_bytes()));
    let new_hash = hex::encode(Sha2Sha256::digest(new_refresh.as_bytes()));
    for (hash, expected_consumed, label) in [
        (old_hash.as_str(), true, "old"),
        (new_hash.as_str(), false, "new"),
    ] {
        let mut rows = db
            .query(
                "SELECT used_at FROM refresh_tokens WHERE token_hash = ?",
                [hash],
            )
            .await
            .unwrap();
        let used_at: Option<String> = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            used_at.is_some(),
            expected_consumed,
            "{label} refresh token used_at consumption state"
        );
    }
}

#[tokio::test]
async fn test_refresh_reuse_revokes_family() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let (_login, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;

    let (status, new_refresh, _) = post_refresh(&app, &refresh).await;
    assert_eq!(status, StatusCode::OK);

    // 古いトークンの再提示は盗用検知となり、新しいトークンも失効する。
    let (status, _, _) = post_refresh(&app, &refresh).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = post_refresh(&app, &new_refresh).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the whole family must be revoked"
    );

    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE used_at IS NULL",
            (),
        )
        .await
        .unwrap();
    let active: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        active, 0,
        "no refresh token in the family may remain active"
    );
}

#[tokio::test]
async fn test_refresh_rejects_unknown_token() {
    let (app, _oidc, _mock, _db) = setup_app_with_oidc().await;
    let (status, _, _) = post_refresh(&app, "not-a-real-token").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_logout_revokes_refresh_family() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let (login, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;
    let token = login["token"].as_str().unwrap().to_string();

    // R2-AUTH item2: JWT の sub と Cookie の refresh_tokens.sub が不一致なら
    // ファミリを更新せず 401 を返す。別 sub / 別 family の行を仕込んで検証する。
    let foreign = "foreign-sub-refresh-token";
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES (?, ?, ?, ?)",
        (
            sha256_hex(foreign.as_bytes()),
            "foreign-sub".to_string(),
            "foreign-family".to_string(),
            (chrono::Utc::now() + chrono::Duration::days(30)).to_rfc3339(),
        ),
    )
    .await
    .unwrap();
    let mismatch = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/logout")
                .header("authorization", format!("Bearer {token}"))
                .header(header::COOKIE, format!("refresh_token={foreign}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(
        mismatch.status(),
        StatusCode::UNAUTHORIZED,
        "refresh token with a different sub must not be accepted for logout"
    );
    // ADR-0013 P4 item5: sub 不一致の 401 でも refresh_token 削除 Cookie を付与する。
    let mismatch_cookies: Vec<String> = mismatch
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_owned))
        .collect();
    let deletion = mismatch_cookies
        .iter()
        .find(|cookie| cookie.starts_with("refresh_token="))
        .expect("sub mismatch must still delete the refresh cookie");
    assert!(deletion.starts_with("refresh_token=;"), "{deletion}");
    assert!(deletion.contains("Max-Age=0"), "{deletion}");
    assert!(
        !deletion.contains(foreign),
        "the mismatched token must not be echoed"
    );
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE family_id = ? AND used_at IS NULL",
            ["foreign-family".to_string()],
        )
        .await
        .unwrap();
    let active: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        active, 1,
        "mismatched sub must not revoke the foreign family"
    );
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE used_at IS NULL",
            (),
        )
        .await
        .unwrap();
    let active: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        active, 2,
        "the real family must also stay active on mismatch"
    );

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/logout")
                .header("authorization", format!("Bearer {token}"))
                .header(header::COOKIE, format!("refresh_token={refresh}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let (status, _, _) = post_refresh(&app, &refresh).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "logout must revoke the family"
    );
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE sub = ? AND used_at IS NULL",
            [login["user_hash"].as_str().unwrap().to_string()],
        )
        .await
        .unwrap();
    let active: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(active, 0, "logout must revoke the matching family");
    // 不一致側のファミリは最後まで未消費のまま（更新されなかった証拠）。
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE family_id = ? AND used_at IS NULL",
            ["foreign-family".to_string()],
        )
        .await
        .unwrap();
    let active: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(active, 1, "mismatched family must remain untouched");
}

/// back-channel logout の sub 失効は、失効前に発行された未使用 refresh token
/// も DB 上で消費するため、そのトークンからの refresh は 401 になる。
#[tokio::test]
async fn test_backchannel_logout_consumes_unused_refresh_tokens() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let (login, refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;
    let sub = login["user_hash"].as_str().unwrap().to_string();

    let claims = jsonwebtoken::decode::<common::Claims>(
        login["token"].as_str().unwrap(),
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let logout_token = mock.logout_token_for_sub(&claims.sub);
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // 未使用トークンが DB に残っていないこと（再起動後も効く永続状態）。
    let mut rows = db
        .query(
            "SELECT COUNT(*) FROM refresh_tokens WHERE sub = ? AND used_at IS NULL",
            [sub.clone()],
        )
        .await
        .unwrap();
    let active: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        active, 0,
        "logout must consume every unused token for the sub"
    );

    let (status, _, _) = post_refresh(&app, &refresh).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a token issued before logout must not refresh the session"
    );
}

/// 回帰: backchannel_logout の sub 失効は refresh 消費より前に DB 閾値をコミットする。
/// refresh 側の書き込みが失敗しても DB の閾値は残り、再起動後も失効が維持される。
#[tokio::test]
async fn test_backchannel_logout_commits_db_threshold_before_refresh_revocation() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let (login, _refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;
    let claims = jsonwebtoken::decode::<common::Claims>(
        login["token"].as_str().unwrap(),
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let sub = claims.sub.clone();
    let logout_token = mock.logout_token_for_sub(&sub);

    // refresh 消費を失敗させ、DB 閾値が先に確定していることを確認する。
    db.execute("DROP TABLE refresh_tokens", ()).await.unwrap();

    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let mut rows = db
        .query("SELECT COUNT(*) FROM revoked_subs WHERE sub = ?", [sub])
        .await
        .unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(
        count, 1,
        "DB threshold must be committed before refresh revocation"
    );
}

/// 再起動相当（in-memory の失効閾値が空）でも、DB の sub 失効閾値が残っていれば
/// refresh を拒否する。未使用トークンが競合で残った場合の多層防御。
#[tokio::test]
async fn test_refresh_rejects_revoked_sub_with_empty_in_memory_state() {
    let (app, oidc, mock, db) = setup_app_with_oidc().await;
    let (login, _refresh) = oidc_login_with_refresh(&app, &oidc, &mock).await;
    let claims = jsonwebtoken::decode::<common::Claims>(
        login["token"].as_str().unwrap(),
        &jsonwebtoken::DecodingKey::from_secret(TEST_JWT_SECRET.as_bytes()).unwrap(),
        &jsonwebtoken::Validation::default(),
    )
    .unwrap()
    .claims;
    let logout_token = mock.logout_token_for_sub(&claims.sub);
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::post("/auth/backchannel-logout")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("logout_token={logout_token}")))
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // 失効と競合して未使用のまま残ったトークンを模擬する。
    let escaped = "escaped-refresh-token";
    let hash = hex::encode(Sha2Sha256::digest(escaped.as_bytes()));
    db.execute(
        "INSERT INTO refresh_tokens (token_hash, sub, family_id, expires_at)
         VALUES (?, ?, ?, '2999-01-01T00:00:00Z')",
        (hash, claims.sub.clone(), "escaped-family"),
    )
    .await
    .unwrap();

    // プロセス再起動相当: メモリの失効表は空だが DB は同じものを共有する。
    let state = Arc::new(AppState {
        db: db.clone(),
        read_db: crate::ReadDbPool::single_shared(db.clone()),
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
        oidc: Some(oidc.clone()),
        revoked_sessions: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        revoked_subs_before: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        age_policy: common::age::AgePolicy::default(),
        moderation_operators: Arc::new(std::collections::HashSet::new()),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        metrics: Arc::new(crate::Metrics::default()),
        expose_internal_errors: false,
        rate_limit: None,
        pinata_jwt: None,
        allowed_origins: vec![HeaderValue::from_static("http://localhost:8080")],
    });
    let restarted = build_router(state);

    let (status, _, _) = post_refresh(&restarted, escaped).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "DB-persisted sub revocation must block refresh after restart"
    );
}

#[tokio::test]
async fn test_refresh_rejects_missing_cookie() {
    let (app, _oidc, _mock, _db) = setup_app_with_oidc().await;
    let response = app
        .oneshot(with_peer(
            Request::post("/auth/refresh")
                .header(header::ORIGIN, "http://localhost:8080")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
