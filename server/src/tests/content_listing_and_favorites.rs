use super::*;

async fn insert_content_meta(
    db: &libsql::Connection,
    cid: &str,
    kind: &str,
    title: &str,
    description: &str,
    tags: &str,
    created_at: &str,
) {
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, price, title, description, tags, created_at)
         VALUES (?, ?, 'test_user', 'sum', 'Approved', 0, ?, ?, ?, ?)",
        (cid, kind, title, description, tags, created_at),
    )
    .await
    .unwrap();
}

async fn get_content_list(
    app: &Router,
    token: &str,
    query: &str,
) -> (StatusCode, Vec<serde_json::Value>) {
    let uri = format!("/content{query}");
    let response = app
        .clone()
        .oneshot(with_peer(
            Request::get(uri.as_str())
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
            test_ipv6_peer(),
        ))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let items: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    (status, items)
}

fn listed_cids(items: &[serde_json::Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| item["cid"].as_str().unwrap().to_string())
        .collect()
}

/// ASCII 安全文字だけを残し、それ以外を percent-encode する（テスト用）。
fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// q / tag / type の絞り込みと、追加メタデータが JSON で返ることを検証する。
#[tokio::test]
async fn test_list_contents_filters_by_query_tag_and_type() {
    let (app, db) = setup_app_with_db().await;
    db.execute("DELETE FROM contents", ()).await.unwrap();
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111B",
        "Illustration",
        "Cat illustration",
        "A cute cat",
        "fantasy,art",
        "2026-01-04 00:00:00",
    )
    .await;
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111H",
        "Novel",
        "Dog novel",
        "A brave story",
        "dog,novel",
        "2026-01-03 00:00:00",
    )
    .await;
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111C",
        "Illustration",
        "Landscape",
        "Nice colors",
        "cat,fantasy",
        "2026-01-02 00:00:00",
    )
    .await;
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111D",
        "Novel",
        "Poetry",
        "Verses",
        "story,catlike",
        "2026-01-01 00:00:00",
    )
    .await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    // q は title / description の部分一致（tags は検索しない）。
    let (status, items) = get_content_list(&app, &token, "?q=cat").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed_cids(&items),
        vec!["QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111B"]
    );

    // tag はカンマ区切りの各タグの前方一致（先頭・カンマ後ともに該当）。
    let (_, items) = get_content_list(&app, &token, "?tag=cat").await;
    assert_eq!(
        listed_cids(&items),
        vec![
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111C",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111D"
        ]
    );

    // type は完全一致。未知の値は 400 ではなく 0 件。
    let (_, items) = get_content_list(&app, &token, "?type=Novel").await;
    assert_eq!(
        listed_cids(&items),
        vec![
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111H",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111D"
        ]
    );
    let (status, items) = get_content_list(&app, &token, "?type=Unknown").await;
    assert_eq!(status, StatusCode::OK);
    assert!(items.is_empty());

    // 複数条件は AND。既定の並び順（新着順）も維持される。
    let (_, items) = get_content_list(&app, &token, "?type=Novel&tag=cat").await;
    assert_eq!(
        listed_cids(&items),
        vec!["QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111D"]
    );

    // 追加メタデータが既存5項目と一緒に JSON で返る。
    let (_, items) = get_content_list(&app, &token, "?q=Landscape").await;
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0]["cid"],
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111C"
    );
    assert_eq!(items[0]["title"], "Landscape");
    assert_eq!(items[0]["description"], "Nice colors");
    assert_eq!(items[0]["tags"], serde_json::json!(["cat", "fantasy"]));
    assert_eq!(items[0]["type"], "Illustration");
    assert_eq!(items[0]["status"], "Approved");
    assert_eq!(items[0]["price"], 0);
}

/// price が NULL の Approved 行があっても一覧は 500 にならず、
/// 購入不可を表す 0 として返る（エクスポート側の Option<i64> と経路を揃える）。
#[tokio::test]
async fn test_list_contents_null_price_is_returned_as_zero() {
    let (app, db) = setup_app_with_db().await;
    db.execute("DELETE FROM contents", ()).await.unwrap();
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status, price, title, description, tags, created_at)
         VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111B',
                 'Illustration', 'test_user', 'sum', 'Approved', NULL,
                 'Null price', 'no price', '', '2026-01-05 00:00:00')",
        (),
    )
    .await
    .unwrap();
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let (status, items) = get_content_list(&app, &token, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0]["cid"],
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111B"
    );
    assert_eq!(items[0]["price"], 0);
}

#[tokio::test]
async fn test_list_contents_limit_boundaries_and_offset() {
    let (app, db) = setup_app_with_db().await;
    db.execute("DELETE FROM contents", ()).await.unwrap();
    // 有効な CIDv0（Qm + base58 44 文字）を day から生成する。
    let cid_of = |day: u32| format!("Qm{}{day:03}", "1".repeat(41));
    for day in 1..=5 {
        insert_content_meta(
            &db,
            &cid_of(day),
            "Illustration",
            &format!("title {day}"),
            "",
            "",
            &format!("2026-01-{day:02} 00:00:00"),
        )
        .await;
    }
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    // 全5件しかないため、範囲外が既定 50 へフォールバックすれば 5 件返る。
    for (query, expected_len) in [
        ("", 5),
        ("?limit=1", 1),
        ("?limit=100", 5),
        ("?limit=0", 5),
        ("?limit=101", 5),
    ] {
        let (status, items) = get_content_list(&app, &token, query).await;
        assert_eq!(status, StatusCode::OK, "query={query}");
        assert_eq!(items.len(), expected_len, "query={query}");
    }

    // 新着順 5,4,3,2,1 の 3 件目以降から 2 件。
    let (_, items) = get_content_list(&app, &token, "?limit=2&offset=2").await;
    assert_eq!(listed_cids(&items), vec![cid_of(3), cid_of(2)]);
    let (_, items) = get_content_list(&app, &token, "?offset=10").await;
    assert!(items.is_empty());
}

#[tokio::test]
async fn test_like_wildcards_are_literal() {
    let (app, db) = setup_app_with_db().await;
    db.execute("DELETE FROM contents", ()).await.unwrap();
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111a",
        "Illustration",
        "plain title",
        "plain description",
        "plain",
        "2026-01-02 00:00:00",
    )
    .await;
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111p",
        "Illustration",
        "50%_done",
        "note",
        "%_tag",
        "2026-01-01 00:00:00",
    )
    .await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    // エスケープされていれば "%" / "_" はリテラルとして扱われ、QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111p だけに一致する。
    for query in ["%", "_"] {
        let (_, items) =
            get_content_list(&app, &token, &format!("?q={}", percent_encode(query))).await;
        assert_eq!(
            listed_cids(&items),
            vec!["QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111p"],
            "query={query}"
        );
    }
    let (_, items) = get_content_list(&app, &token, &format!("?tag={}", percent_encode("%"))).await;
    assert_eq!(
        listed_cids(&items),
        vec!["QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111p"]
    );

    // SQL 断片を入れても全件ヒットせず、リテラル文字列として扱われる。
    let injection = "%' OR 1=1 --";
    let (_, items) =
        get_content_list(&app, &token, &format!("?q={}", percent_encode(injection))).await;
    assert!(
        items.is_empty(),
        "LIKE wildcards must not be interpreted as SQL or patterns"
    );
}

/// title / description / tags を付けた multipart 本文を組み立てる。
/// 必須フィールドは既存ヘルパーに任せ、末尾のクロージングデリミタ直前に差し込む。
fn multipart_upload_body_with_metadata(
    boundary: &str,
    file_bytes: &[u8],
    title: Option<&str>,
    description: Option<&str>,
    tags: Option<&str>,
) -> Vec<u8> {
    let closing = format!("\r\n--{boundary}--\r\n");
    let mut body = multipart_upload_body_full(
        boundary,
        "upload.jxl",
        "image/jxl",
        file_bytes,
        None,
        "test_user",
        &[0u8; 256],
    );
    body.truncate(body.len() - closing.len());
    for (name, value) in [
        ("title", title),
        ("description", description),
        ("tags", tags),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.map(|value| (name, value)))
    {
        // 値の直後の CRLF は次のデリミタの一部なので、ここでは付けない。
        body.extend_from_slice(
            format!(
                "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(closing.as_bytes());
    body
}

#[tokio::test]
async fn test_upload_rejects_oversized_metadata() {
    let (app, db) = setup_app_with_db().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    let long_title = "a".repeat(MAX_CONTENT_TITLE_BYTES + 1);
    let long_description = "a".repeat(MAX_CONTENT_DESCRIPTION_BYTES + 1);
    let many_tags = ["t"; MAX_CONTENT_TAGS + 1].join(",");
    let long_tag = "a".repeat(MAX_CONTENT_TAG_BYTES + 1);
    let cases: Vec<(Option<&str>, Option<&str>, Option<&str>)> = vec![
        (Some(&long_title), None, None),
        (None, Some(&long_description), None),
        (None, None, Some(&many_tags)),
        (None, None, Some(&long_tag)),
    ];
    for (index, (title, description, tags)) in cases.into_iter().enumerate() {
        let boundary = format!("oversized-meta-{index}");
        let body = multipart_upload_body_with_metadata(
            &boundary,
            &[0xFF, 0x0A, 0x01, index as u8],
            title,
            description,
            tags,
        );
        let (status, response) = send_upload(&app, &token, &boundary, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "case {index}: {response}");
    }

    // 拒否されたアップロードは保存されない（fixture の1件だけが残る）。
    let mut rows = db.query("SELECT COUNT(*) FROM contents", ()).await.unwrap();
    let count: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn test_upload_accepts_optional_metadata() {
    let (app, db) = setup_app_with_db().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    // 境界値ちょうどは受理される。
    let boundary = "metadata-boundary";
    let body = multipart_upload_body_with_metadata(
        boundary,
        &[0xFF, 0x0A, 0x01],
        Some(&"a".repeat(MAX_CONTENT_TITLE_BYTES)),
        Some(&"b".repeat(MAX_CONTENT_DESCRIPTION_BYTES)),
        Some(
            &(0..MAX_CONTENT_TAGS)
                .map(|i| format!("t{i}"))
                .collect::<Vec<_>>()
                .join(","),
        ),
    );
    let (status, response) = send_upload(&app, &token, boundary, body).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "boundary values must be accepted: {response}"
    );

    // 空文字（クライアントが常に送る値）とタグの前後空白も受理される。
    let boundary = "metadata-empty";
    let body = multipart_upload_body_with_metadata(
        boundary,
        &[0xFF, 0x0A, 0x02],
        Some("My cat"),
        Some("A description"),
        Some(" cat , fantasy "),
    );
    let (status, response) = send_upload(&app, &token, boundary, body).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let cid: String = serde_json::from_str(&response).unwrap();
    let mut rows = db
        .query(
            "SELECT title, description, tags FROM contents WHERE cid = ?",
            [cid],
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let title: String = row.get(0).unwrap();
    let description: String = row.get(1).unwrap();
    let tags: String = row.get(2).unwrap();
    assert_eq!(title, "My cat");
    assert_eq!(description, "A description");
    assert_eq!(tags, "cat,fantasy");

    let boundary = "metadata-blank";
    let body = multipart_upload_body_with_metadata(
        boundary,
        &[0xFF, 0x0A, 0x03],
        Some(""),
        Some(""),
        Some(""),
    );
    let (status, _) = send_upload(&app, &token, boundary, body).await;
    assert_eq!(status, StatusCode::OK, "empty metadata must be accepted");
}

async fn delete_favorite(app: &Router, token: &str, cid: &str) -> (StatusCode, serde_json::Value) {
    send_favorite_request(app, axum::http::Method::DELETE, token, cid, Body::empty()).await
}

#[tokio::test]
async fn test_favorite_add_and_remove_are_idempotent() {
    let (app, db) = setup_app_with_db().await;
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;

    // 同じ CID を2回追加しても行は1つだけ（UNIQUE + INSERT OR IGNORE）。
    for _ in 0..2 {
        let (status, body) = post_favorite(
            &app,
            &token,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "response: {body}");
        assert_eq!(body, json!({"is_favorite": true}));
        let parsed: FavoriteResponse = serde_json::from_value(body).unwrap();
        assert!(parsed.is_favorite);
        assert_eq!(
            favorite_count(
                &db,
                "test_user",
                "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
            )
            .await,
            1
        );
    }

    // 未登録の削除も冪等で、行が0件のまま成功する。
    for _ in 0..2 {
        let (status, body) = delete_favorite(
            &app,
            &token,
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "response: {body}");
        assert_eq!(body, json!({"is_favorite": false}));
        let parsed: FavoriteResponse = serde_json::from_value(body).unwrap();
        assert!(!parsed.is_favorite);
        assert_eq!(
            favorite_count(
                &db,
                "test_user",
                "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
            )
            .await,
            0
        );
    }

    // 削除後に再追加できる。
    let (status, _) = post_favorite(
        &app,
        &token,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        favorite_count(
            &db,
            "test_user",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn test_favorite_requires_auth_and_valid_approved_cid() {
    let (app, db) = setup_app_with_db().await;

    // 未認証は 401（ POST / DELETE とも）。
    for method in [axum::http::Method::POST, axum::http::Method::DELETE] {
        let response = app
            .clone()
            .oneshot(with_peer(
                Request::builder()
                    .method(method)
                    .uri("/content/QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g/favorite")
                    .body(Body::empty())
                    .unwrap(),
                test_ipv6_peer(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    // 英数字以外の CID は既存の is_safe_cid で拒否される。
    let (status, _) = post_favorite(&app, &token, "bad-cid!").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Approved 以外は対象にできない。
    db.execute(
        "INSERT INTO contents (cid, type, owner_hash, checksum, status)
         VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111b', 'Illustration', 'test_user', 'sum', 'Reported')",
        (),
    )
    .await
    .unwrap();
    let (status, _) = post_favorite(
        &app,
        &token,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111b",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        favorite_count(
            &db,
            "test_user",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111b"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn test_favorite_uses_claims_sub_only() {
    let (app, db) = setup_app_with_db().await;
    // FK のため attacker も users に存在するものとする（OIDC 経由で作成される）。
    db.execute("INSERT INTO users (user_hash) VALUES ('attacker')", ())
        .await
        .unwrap();
    let victim_token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let attacker_token = generate_token(TEST_JWT_SECRET, "attacker").await;

    // 攻撃者のトークン + 本文に被害者の user_hash を入れても無視され、
    // 増えるのは攻撃者自身の行だけ。
    let body = Body::from(json!({"user_hash": "test_user"}).to_string());
    let (status, response) = send_favorite_request(
        &app,
        axum::http::Method::POST,
        &attacker_token,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
        body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "response: {response}");
    assert_eq!(
        favorite_count(
            &db,
            "test_user",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
        )
        .await,
        0
    );
    assert_eq!(
        favorite_count(
            &db,
            "attacker",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
        )
        .await,
        1
    );

    // 攻撃者の削除も攻撃者の行にだけ作用する。
    let (status, _) = delete_favorite(
        &app,
        &attacker_token,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        favorite_count(
            &db,
            "test_user",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
        )
        .await,
        0
    );
    assert_eq!(
        favorite_count(
            &db,
            "attacker",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
        )
        .await,
        0
    );

    // 被害者本人の追加は被害者の行だけを作る。
    let (status, _) = post_favorite(
        &app,
        &victim_token,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        favorite_count(
            &db,
            "test_user",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
        )
        .await,
        1
    );
    assert_eq!(
        favorite_count(
            &db,
            "attacker",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn test_favorite_only_lists_own_favorites_only() {
    let (app, db) = setup_app_with_db().await;
    db.execute("DELETE FROM contents", ()).await.unwrap();
    db.execute("INSERT INTO users (user_hash) VALUES ('attacker')", ())
        .await
        .unwrap();
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111N",
        "Illustration",
        "mine",
        "",
        "",
        "2026-01-04 00:00:00",
    )
    .await;
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111P",
        "Illustration",
        "other",
        "",
        "",
        "2026-01-03 00:00:00",
    )
    .await;
    insert_content_meta(
        &db,
        "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111a",
        "Illustration",
        "plain",
        "",
        "",
        "2026-01-02 00:00:00",
    )
    .await;
    db.execute(
        "INSERT INTO favorites (user_hash, cid) VALUES ('test_user', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111N')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO favorites (user_hash, cid) VALUES ('attacker', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111P')",
        (),
    )
    .await
    .unwrap();
    let token = generate_token(TEST_JWT_SECRET, "test_user").await;
    let attacker_token = generate_token(TEST_JWT_SECRET, "attacker").await;

    // 絞り込みなし: 全件を新着順で返し、is_favorite は閲覧者視点。
    let (status, items) = get_content_list(&app, &token, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed_cids(&items),
        vec![
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111N",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111P",
            "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111a"
        ]
    );
    assert_eq!(items[0]["is_favorite"], true);
    assert_eq!(items[1]["is_favorite"], false);
    assert_eq!(items[2]["is_favorite"], false);
    let (_, items) = get_content_list(&app, &attacker_token, "").await;
    assert_eq!(items[0]["is_favorite"], false);
    assert_eq!(items[1]["is_favorite"], true);

    // favorite_only は "1" / "true"（大小文字無視・前後空白許容）で本人分のみ。
    for query in [
        "?favorite_only=1",
        "?favorite_only=true",
        "?favorite_only=TRUE",
        "?favorite_only=%201%20",
    ] {
        let (status, items) = get_content_list(&app, &token, query).await;
        assert_eq!(status, StatusCode::OK, "query={query}");
        assert_eq!(
            listed_cids(&items),
            vec!["QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111N"],
            "query={query}"
        );
    }
    let (_, items) = get_content_list(&app, &attacker_token, "?favorite_only=1").await;
    assert_eq!(
        listed_cids(&items),
        vec!["QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111P"]
    );

    // それ以外の値は絞り込みなし（安全側の既定）。
    for query in [
        "?favorite_only=0",
        "?favorite_only=false",
        "?favorite_only=maybe",
    ] {
        let (_, items) = get_content_list(&app, &token, query).await;
        assert_eq!(items.len(), 3, "query={query}");
    }

    // 既存条件との AND とページング。JOIN の重複で件数が壊れないことを確認する。
    let (_, items) = get_content_list(
        &app,
        &token,
        "?favorite_only=1&q=mine&type=Illustration&limit=1&offset=0",
    )
    .await;
    assert_eq!(
        listed_cids(&items),
        vec!["QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111N"]
    );
    let (_, items) = get_content_list(&app, &token, "?favorite_only=1&offset=1").await;
    assert!(items.is_empty());

    // Approved 限定は維持。Reported に変えたコンテンツはお気に入り一覧から消える。
    db.execute(
        "UPDATE contents SET status = 'Reported' WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111N'",
        (),
    )
    .await
    .unwrap();
    let (_, items) = get_content_list(&app, &token, "?favorite_only=1").await;
    assert!(items.is_empty());
}

#[test]
fn test_content_meta_backward_compatible_without_is_favorite() {
    let legacy = json!({
        "cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111R",
        "checksum": "sum",
        "type": "Illustration",
        "status": "Approved",
        "price": 0,
        "title": "",
        "description": "",
        "tags": [],
    });
    let meta: ContentMeta = serde_json::from_value(legacy).unwrap();
    assert!(!meta.is_favorite, "旧 JSON は false として読める");

    let mut current = json!({
        "cid": "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111G",
        "checksum": "sum",
        "type": "Novel",
        "status": "Approved",
        "price": 0,
        "title": "title",
        "description": "description",
        "tags": ["cat"],
        "is_favorite": true,
    });
    let meta: ContentMeta = serde_json::from_value(current.clone()).unwrap();
    assert!(meta.is_favorite);
    assert_eq!(serde_json::to_value(&meta).unwrap(), current);

    current["is_favorite"] = json!(false);
    let meta: ContentMeta = serde_json::from_value(current).unwrap();
    assert!(!meta.is_favorite);
}

#[test]
fn test_favorite_only_parser_and_query_builder() {
    let make = |value: Option<&str>| ContentQuery {
        q: None,
        tag: None,
        content_type: None,
        limit: None,
        offset: None,
        favorite_only: value.map(ToString::to_string),
    };
    for truthy in ["1", "true", "TRUE", " true "] {
        assert!(
            parse_content_query(&make(Some(truthy))).favorite_only,
            "truthy={truthy:?}"
        );
    }
    for falsy in [None, Some("0"), Some("false"), Some("yes"), Some("")] {
        assert!(
            !parse_content_query(&make(falsy)).favorite_only,
            "falsy={falsy:?}"
        );
    }

    let (sql_false, params_false) =
        build_content_query(&parse_content_query(&make(None)), "viewer_sub");
    assert_eq!(sql_false.matches("EXISTS").count(), 1);
    assert_eq!(params_false.len(), 3); // SELECT 用 sub + limit + offset
    let filter = parse_content_query(&make(Some("1")));
    let (sql_true, params_true) = build_content_query(&filter, "viewer_sub");
    assert_eq!(sql_true.matches("EXISTS").count(), 2);
    assert_eq!(params_true.len(), 4); // 上記 + favorite_only 用 sub
    assert!(sql_true.contains("FROM favorites"));
    assert!(
        !sql_true.contains("viewer_sub"),
        "sub は SQL 文へ埋め込まずバインドする"
    );
    assert!(
        params_true
            .iter()
            .any(|value| matches!(value, libsql::Value::Text(text) if text == "viewer_sub"))
    );
}

#[tokio::test]
async fn test_migration_012_favorites_unique_and_cascade() {
    let db = Builder::new_local(":memory:")
        .build()
        .await
        .unwrap()
        .connect()
        .unwrap();
    crate::migration::run_migrations(&db).await.unwrap();
    // libsql の既定に依存せず、CASCADE の検証のため FK を有効化する。
    db.execute("PRAGMA foreign_keys = ON", ()).await.unwrap();
    db.execute("INSERT INTO users (user_hash) VALUES ('u1')", ())
        .await
        .unwrap();
    db.execute("INSERT INTO users (user_hash) VALUES ('u2')", ())
        .await
        .unwrap();
    db.execute(
        "INSERT INTO contents (cid, checksum) VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L', 'sum')",
        (),
    )
    .await
    .unwrap();

    // UNIQUE(user_hash, cid): 同じ組の2回目の INSERT は失敗する。
    db.execute(
        "INSERT INTO favorites (user_hash, cid) VALUES ('u1', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L')",
        (),
    )
    .await
    .unwrap();
    assert!(
        db.execute(
            "INSERT INTO favorites (user_hash, cid) VALUES ('u1', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L')",
            (),
        )
        .await
        .is_err(),
        "duplicate favorite must violate UNIQUE(user_hash, cid)"
    );
    db.execute(
        "INSERT OR IGNORE INTO favorites (user_hash, cid) VALUES ('u1', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L')",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        favorite_count(&db, "u1", "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L").await,
        1
    );
    // 別ユーザーなら同じ CID を登録できる。
    db.execute(
        "INSERT INTO favorites (user_hash, cid) VALUES ('u2', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L')",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        favorite_count(&db, "u2", "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L").await,
        1
    );

    // 指定のインデックスが作成されている。
    let mut rows = db
        .query(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND name IN ('idx_favorites_user_cid', 'idx_favorites_user_created')",
            (),
        )
        .await
        .unwrap();
    let mut names = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        names.push(row.get::<String>(0).unwrap());
    }
    names.sort();
    assert_eq!(
        names,
        vec!["idx_favorites_user_cid", "idx_favorites_user_created"]
    );

    // FK CASCADE: コンテンツを削除すると両ユーザーのお気に入りも消える。
    db.execute(
        "DELETE FROM contents WHERE cid = 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L'",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        favorite_count(&db, "u1", "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L").await,
        0
    );
    assert_eq!(
        favorite_count(&db, "u2", "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111L").await,
        0
    );

    // ユーザー削除でも CASCADE する（別のコンテンツで確認）。
    db.execute(
        "INSERT INTO contents (cid, checksum) VALUES ('QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111M', 'sum')",
        (),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO favorites (user_hash, cid) VALUES ('u1', 'QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111M')",
        (),
    )
    .await
    .unwrap();
    db.execute("DELETE FROM users WHERE user_hash = 'u1'", ())
        .await
        .unwrap();
    assert_eq!(
        favorite_count(&db, "u1", "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111M").await,
        0
    );
}
