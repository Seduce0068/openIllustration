use super::*;

/// ADR-0002: OIDC start と callback で PPID をセッションJWTへ結合する。
/// OIDC: max_age 設定時は認証要求に max_age を付与し、auth_time を検証する。
#[tokio::test]
async fn test_oidc_max_auth_age() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    oidc.set_max_auth_age(Some(300));

    // 認証開始 URL に max_age が含まれる。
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
    assert!(
        started["authorization_url"]
            .as_str()
            .unwrap()
            .contains("max_age=300")
    );
    let auth_state = started["state"].as_str().unwrap().to_string();

    // 新鮮な auth_time は受理される。
    let now = chrono::Utc::now().timestamp() as usize;
    *mock.auth_time.lock().unwrap() = Some(now);
    *mock.nonce.lock().unwrap() = Some(oidc.pending_nonce(&auth_state).unwrap());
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

    // 古すぎる auth_time は拒否される。
    let auth_state = {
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
        started["state"].as_str().unwrap().to_string()
    };
    *mock.auth_time.lock().unwrap() = Some(now - 3600);
    *mock.nonce.lock().unwrap() = Some(oidc.pending_nonce(&auth_state).unwrap());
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // auth_time 欠落も拒否される（fail-closed）。
    let auth_state = {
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
        started["state"].as_str().unwrap().to_string()
    };
    *mock.auth_time.lock().unwrap() = None;
    *mock.nonce.lock().unwrap() = Some(oidc.pending_nonce(&auth_state).unwrap());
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
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// OIDC: 要求 acr/amr を満たす ID トークンのみ受理する（fail-closed）。
#[tokio::test]
async fn test_oidc_required_acr_amr() {
    let (app, oidc, mock, _db) = setup_app_with_oidc().await;
    *mock.state.assurance.lock().unwrap() = Some((
        "urn:example:loa:2".to_string(),
        vec!["pwd".into(), "otp".into()],
    ));
    oidc.set_required_assurance(
        vec!["urn:example:loa:2".to_string()],
        vec!["pwd".to_string(), "otp".to_string()],
    );

    // 満たす場合は既存フローどおり成功する。
    let body = oidc_login(&app, oidc.as_ref(), &mock).await;
    assert_eq!(body["authorized"], true);

    // 要求 amr を増やすと不足で拒否される。
    oidc.set_required_assurance(
        vec!["urn:example:loa:2".to_string()],
        vec!["pwd".to_string(), "otp".to_string(), "hwk".to_string()],
    );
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
    *mock.nonce.lock().unwrap() = Some(oidc.pending_nonce(&auth_state).unwrap());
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

#[tokio::test]
async fn test_oidc_start_and_callback() {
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
    assert!(
        started["authorization_url"]
            .as_str()
            .unwrap()
            .contains("code_challenge_method=S256")
    );
    let auth_state = started["state"].as_str().unwrap().to_string();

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
    // R2-SESSION-COOKIE: session Cookie は発行されず、SET_COOKIE は refresh と
    // state 削除の2本だけ。prefix で選んで属性を検証する。
    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    assert_eq!(
        cookies.len(),
        2,
        "callback must set exactly refresh + state deletion cookies: {cookies:?}"
    );
    let refresh = cookies
        .iter()
        .find(|cookie| cookie.starts_with("refresh_token="))
        .expect("callback must set a refresh_token cookie");
    assert!(refresh.contains("HttpOnly"), "{refresh}");
    assert!(refresh.contains("SameSite=Strict"), "{refresh}");
    assert!(refresh.contains("Path=/auth"), "{refresh}");
    let state_deletion = cookies
        .iter()
        .find(|cookie| cookie.starts_with("oidc_state=;"))
        .expect("callback must clear the oidc_state cookie");
    assert!(state_deletion.contains("HttpOnly"), "{state_deletion}");
    assert!(state_deletion.contains("SameSite=Lax"), "{state_deletion}");
    assert!(state_deletion.contains("Max-Age=0"), "{state_deletion}");
    assert!(
        cookies.iter().all(|cookie| !cookie.starts_with("session=")),
        "session cookie must not be issued: {cookies:?}"
    );

    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["authorized"], true);
    assert_eq!(body["user_hash"], "test-ppid");
    assert!(body["token"].as_str().unwrap().len() > 20);
}

/// ログイン CSRF 対策: start が JSON の state と同じ値を oidc_state Cookie に
/// HttpOnly / Path=/auth / SameSite=Lax / Max-Age=600 で格納すること。
#[tokio::test]
async fn test_oidc_start_sets_state_cookie() {
    let (app, _oidc, _mock, _db) = setup_app_with_oidc().await;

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
    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    let state_cookie = cookies
        .iter()
        .find(|cookie| cookie.starts_with("oidc_state="))
        .expect("start must set an oidc_state cookie");

    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let state = started["state"].as_str().expect("start JSON keeps state");
    assert!(
        state_cookie.starts_with(&format!("oidc_state={state};")),
        "cookie value must equal the JSON state: {state_cookie}"
    );
    assert!(state_cookie.contains("HttpOnly"), "{state_cookie}");
    assert!(state_cookie.contains("Path=/auth"), "{state_cookie}");
    assert!(state_cookie.contains("SameSite=Lax"), "{state_cookie}");
    assert!(state_cookie.contains("Max-Age=600"), "{state_cookie}");
    // mock（cookie_secure=false）では `__Host-` を付けず既存名を維持する。
    // `__Host-` は Secure が必須なので、付けると Cookie が保存されない。
    assert!(
        !cookies
            .iter()
            .any(|cookie| cookie.starts_with("__Host-oidc_state="))
    );
    // テスト構成は cookie_secure=false なので Secure は付かない。
    assert!(!state_cookie.contains("; Secure"), "{state_cookie}");
}

/// 本番相当（cookie_secure=true）では `__Host-oidc_state` / Path=/ / Secure を使い、
/// start→callback が成立すること。削除 Cookie も同名・同 Path になること。
#[tokio::test]
async fn test_oidc_state_cookie_secure_follows_config() {
    let policy = common::age::AgePolicy::default();
    let (app, oidc, mock, _db) =
        setup_app_with_oidc_age_policy_and_cookie_secure(policy, true).await;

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
    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    let state_cookie = cookies
        .iter()
        .find(|cookie| cookie.starts_with("__Host-oidc_state="))
        .expect("secure start must set an __Host-oidc_state cookie")
        .to_string();
    assert!(
        !cookies
            .iter()
            .any(|cookie| cookie.starts_with("oidc_state=")),
        "secure 時は旧名の Cookie を出さない: {cookies:?}"
    );
    let started: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let auth_state = started["state"].as_str().expect("start JSON keeps state");
    assert!(
        state_cookie.starts_with(&format!("__Host-oidc_state={auth_state};")),
        "cookie value must equal the JSON state: {state_cookie}"
    );
    assert!(state_cookie.contains("; Secure"), "{state_cookie}");
    assert!(state_cookie.contains("HttpOnly"), "{state_cookie}");
    assert!(state_cookie.contains("Path=/;"), "{state_cookie}");
    assert!(!state_cookie.contains("Path=/auth"), "{state_cookie}");
    assert!(
        !state_cookie.to_ascii_lowercase().contains("domain="),
        "{state_cookie}"
    );

    let nonce = oidc.pending_nonce(auth_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(nonce);

    // `__Host-oidc_state` を送り返すと callback が成立する（start と同名）。
    let response = app
        .oneshot(with_peer(
            Request::get(format!(
                "/auth/oidc/callback?code=test-code&state={auth_state}"
            ))
            .header(header::COOKIE, format!("__Host-oidc_state={auth_state}"))
            .body(Body::empty())
            .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    let deletion = cookies
        .iter()
        .find(|cookie| cookie.starts_with("__Host-oidc_state="))
        .expect("callback must clear the state cookie")
        .to_string();
    assert!(deletion.starts_with("__Host-oidc_state=;"), "{deletion}");
    assert!(deletion.contains("Max-Age=0"), "{deletion}");
    assert!(deletion.contains("; Secure"), "{deletion}");
    assert!(deletion.contains("Path=/;"), "{deletion}");
    assert!(!deletion.contains("Path=/auth"), "{deletion}");

    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["authorized"], true);
}

/// state のすり替えを防ぐ double-submit 検証。
/// Cookie 欠落 / 不一致は 401（値をエコーしない）、一致時は従来どおり成功し、
/// 検証後に state Cookie を Max-Age=0 で削除する。
#[tokio::test]
async fn test_oidc_callback_binds_state_to_cookie() {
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
    let nonce = oidc.pending_nonce(&auth_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(nonce);

    let uri = format!("/auth/oidc/callback?code=test-code&state={auth_state}");

    // Cookie 欠落は 401。固定文言のみで state 値はエコーしない。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(uri.as_str()).body(Body::empty()).unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("OIDC state mismatch"), "{text}");
    assert!(
        !text.contains(auth_state.as_str()),
        "state 値をエコーしない: {text}"
    );

    // 不一致 Cookie も 401。エラー文言は同じで、値はエコーしない。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(header::COOKIE, "oidc_state=attacker-controlled-state")
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("OIDC state mismatch"), "{text}");
    assert!(
        !text.contains("attacker-controlled-state"),
        "Cookie 値をエコーしない: {text}"
    );

    // 検証前に拒否しているので pending はまだ消費されていない。
    assert!(oidc.pending_nonce(&auth_state).is_some());

    // 一致 Cookie は従来どおり成功し、state Cookie が削除される。
    let response = app
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(header::COOKIE, format!("oidc_state={auth_state}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    let deletion = cookies
        .iter()
        .find(|cookie| cookie.starts_with("oidc_state="))
        .expect("callback must clear the state cookie");
    assert!(deletion.starts_with("oidc_state=;"), "{deletion}");
    assert!(deletion.contains("Max-Age=0"), "{deletion}");
    assert!(deletion.contains("HttpOnly"), "{deletion}");
    assert!(deletion.contains("Path=/auth"), "{deletion}");
    assert!(deletion.contains("SameSite=Lax"), "{deletion}");

    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["authorized"], true);
    assert!(oidc.pending_nonce(&auth_state).is_none());
}

/// デコード不能なバイト列を含む state Cookie は fail-closed で 401。
/// 不正バイトはエコーせず固定文言 "OIDC state mismatch" のみを返す。
#[tokio::test]
async fn test_oidc_callback_rejects_undecodable_state_cookie() {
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
    let nonce = oidc.pending_nonce(&auth_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(nonce);

    let uri = format!("/auth/oidc/callback?code=test-code&state={auth_state}");

    // \xff は HeaderValue としては有効な obs-text だが UTF-8 としてはデコード不能。
    // state_from_cookie の to_str 失敗経路で検証失敗扱いになることを確認する。
    let bad_cookie = HeaderValue::from_bytes(b"oidc_state=\xff").expect("raw cookie header");
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(header::COOKIE, bad_cookie)
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("OIDC state mismatch"), "{text}");
    assert!(
        !text.contains(auth_state.as_str()),
        "state 値をエコーしない: {text}"
    );

    // 検証前に拒否しているので pending は消費されず、正規フローは成立する。
    assert!(oidc.pending_nonce(&auth_state).is_some());
    let response = app
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(header::COOKIE, format!("oidc_state={auth_state}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// state Cookie が同一名で重複した場合は攻撃の兆候として 401 にする。
/// 攻撃者値が先に来て query.state と一致しても受け付けない（旧 find_map の先勝ち回帰）。
#[tokio::test]
async fn test_oidc_callback_rejects_duplicate_state_cookies() {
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
    let nonce = oidc.pending_nonce(&auth_state).expect("pending nonce");
    *mock.nonce.lock().unwrap() = Some(nonce);

    const ATTACKER: &str = "attacker-controlled-state";
    let uri = format!("/auth/oidc/callback?code=test-code&state={ATTACKER}");

    // 単一ヘッダ内で同一名が重複（攻撃者値が先）。旧 find_map なら先勝ちで
    // query.state と一致して検証を通ってしまうため、401 になることを検証する。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(
                    header::COOKIE,
                    format!("oidc_state={ATTACKER}; oidc_state={auth_state}"),
                )
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("OIDC state mismatch"), "{text}");
    assert!(!text.contains(ATTACKER), "state 値をエコーしない: {text}");
    assert!(
        !text.contains(auth_state.as_str()),
        "state 値をエコーしない: {text}"
    );

    // 別々の Cookie ヘッダに分かれていても重複なら拒否する。
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header(header::COOKIE, format!("oidc_state={ATTACKER}"))
                .header(header::COOKIE, format!("oidc_state={auth_state}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // 検証前に拒否しているので pending は消費されず、正規フローは成立する。
    assert!(oidc.pending_nonce(&auth_state).is_some());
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
}

/// BAN 済み subject では OIDC callback がセッションを発行しない。
/// `refresh` と同じく `ensure_user_not_banned` の固定文言 ("User is banned") で
/// 403 を返し、INSERT / JWT 発行前に拒否されることを検証する。
#[tokio::test]
async fn test_oidc_callback_rejects_banned_user() {
    for (kind, ban_until) in [("perm", "NULL"), ("timed", "datetime('now', '+1 day')")] {
        let (app, oidc, mock, db) = setup_app_with_oidc().await;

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

        // mock_token が発行する ID トークンの sub は "test-ppid"。
        db.execute(
            &format!(
                "INSERT INTO users (user_hash, is_banned, ban_until) \
                 VALUES ('test-ppid', TRUE, {ban_until})"
            ),
            (),
        )
        .await
        .unwrap();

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
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "{kind}: BAN 済み subject は 403 で拒否されること"
        );

        // セッション JWT / refresh token の Cookie が付いてはならない。
        let cookies: Vec<String> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::to_string)
            .collect();
        assert!(
            cookies.iter().all(|cookie| !cookie.contains("session=")),
            "{kind}: session JWT が発行されてはならない: {cookies:?}"
        );
        assert!(
            cookies
                .iter()
                .all(|cookie| !cookie.contains("refresh_token=")),
            "{kind}: refresh token が発行されてはならない: {cookies:?}"
        );

        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(
            body["error"].as_str(),
            Some("User is banned"),
            "{kind}: BAN 理由は refresh と同じ固定文言であること"
        );

        // トークン発行前に拒否されているため refresh_tokens は空のまま。
        let mut rows = db
            .query("SELECT COUNT(*) FROM refresh_tokens", ())
            .await
            .unwrap();
        let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(count, 0, "{kind}: refresh token が保存されてはならない");
    }
}
