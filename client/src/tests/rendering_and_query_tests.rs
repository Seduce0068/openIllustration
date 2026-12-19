#[test]
fn markdown_raw_html_is_escaped() {
    let markdown = "<img src=x onerror=alert(1)>\n\n<script>alert(1)</script>";
    let rendered = super::render_markdown(markdown);

    assert!(!rendered.contains("<img"));
    assert!(!rendered.contains("<script>"));
    assert!(rendered.contains("&lt;img"));
    assert!(rendered.contains("&lt;script&gt;"));

    // 本番と同じ非空 prefix 経路でもエスケープが維持される。
    let prefix = super::cid_scope_token("cid-a");
    let prefixed = super::render_markdown_scoped(markdown, &prefix);
    assert!(!prefixed.contains("<img"), "{prefixed}");
    assert!(!prefixed.contains("<script>"), "{prefixed}");
    assert!(prefixed.contains("&lt;img"), "{prefixed}");
    assert!(prefixed.contains("&lt;script&gt;"), "{prefixed}");
}

#[test]
fn markdown_unsafe_link_and_image_schemes_are_neutralized() {
    let rendered = super::render_markdown(
        "[script](javascript:alert%281%29) [mixed](JaVaScRiPt:alert%281%29) [data](data:text/html,alert) ![svg](data:image/svg+xml,%3Csvg%20onload=alert%281%29%3E)",
    );

    assert!(!rendered.contains("href=\"javascript:"));
    assert!(!rendered.contains("href=\"JaVaScRiPt:"));
    assert!(!rendered.contains("href=\"data:"));
    assert!(!rendered.contains("src=\"data:"));
    assert!(rendered.contains("href=\"#\""));
    assert!(rendered.contains("src=\"#\""));
    assert!(!super::is_safe_markdown_url(" javascript:alert(1)", false));
    assert!(!super::is_safe_markdown_url("java\tscript:alert(1)", false));
    // Unicode の空白制御文字でスキームを隠すバイパスを拒否する。
    assert!(!super::is_safe_markdown_url(
        "\u{200B}javascript:alert(1)",
        false
    ));
    assert!(!super::is_safe_markdown_url(
        "\u{00A0}javascript:alert(1)",
        false
    ));

    // レンダリング経由でも危険な href/src が残らないことを確認する。
    let rendered = super::render_markdown(
        "[\u{200B}js](javascript:alert%281%29) ![\u{200B}img](javascript:alert%281%29)",
    );
    assert!(!rendered.contains("href=\"javascript:"));
    assert!(!rendered.contains("src=\"javascript:"));
    assert!(rendered.contains("href=\"#\""));
    assert!(rendered.contains("src=\"#\""));

    // 本番と同じ非空 prefix 経路でも危険スキームが中立化される。
    let prefix = super::cid_scope_token("cid-a");
    let dangerous = "[script](javascript:alert%281%29) [data](data:text/html,alert) ![svg](data:image/svg+xml,%3Csvg%20onload=alert%281%29%3E)";
    let prefixed = super::render_markdown_scoped(dangerous, &prefix);
    assert!(!prefixed.contains("href=\"javascript:"), "{prefixed}");
    assert!(!prefixed.contains("href=\"data:"), "{prefixed}");
    assert!(!prefixed.contains("src=\"data:"), "{prefixed}");
    assert!(prefixed.contains("href=\"#\""), "{prefixed}");
    assert!(prefixed.contains("src=\"#\""), "{prefixed}");
}

/// プロトコル相対 URL（`//host/path`）と UNC 形式（`\\host\path`）は
/// スキームが無くてもブラウザが現在のスキームを補完して外部ホストへ
/// 誘導できるため、安全な相対 URL として扱わず中立化する。
#[test]
fn markdown_protocol_relative_and_unc_urls_are_neutralized() {
    for url in [
        "//evil.example/phish",
        "\\\\evil.example\\phish",
        // URL パーサは `\` を `/` に正規化するため混在形式も拒否する。
        "/\\evil.example/phish",
        "\\/evil.example/phish",
    ] {
        assert!(
            !super::is_safe_markdown_url(url, false),
            "unsafe link URL was accepted: {url}"
        );
        assert!(
            !super::is_safe_markdown_url(url, true),
            "unsafe image URL was accepted: {url}"
        );
    }

    // 通常の相対 URL は従来どおり許可される（回帰確認）。
    assert!(super::is_safe_markdown_url("/chapter/1", false));
    assert!(super::is_safe_markdown_url("../chapter/1", true));

    let rendered =
        super::render_markdown("[phish](//evil.example/phish) ![img](//evil.example/img.png)");
    assert!(!rendered.contains("href=\"//evil.example"), "{rendered}");
    assert!(!rendered.contains("src=\"//evil.example"), "{rendered}");
    assert_eq!(rendered.matches("href=\"#\"").count(), 1, "{rendered}");
    assert_eq!(rendered.matches("src=\"#\"").count(), 1, "{rendered}");

    // 中立化カウントにも含まれること。
    let (_, count) = super::render_markdown_with_neutralized_count(
        "[ok](https://example.com) [phish](//evil.example/phish) [phish2](//evil.example/other)",
    );
    assert_eq!(count, 2);
}

/// ビルド時に注入されたオリジンは末尾スラッシュを除去して URL へ連結される。
#[test]
fn api_origin_has_no_trailing_slash() {
    let expected = match option_env!("OIL_API_BASE") {
        Some(value) => value.trim_end_matches('/'),
        None => "http://localhost:3000",
    };
    let rendered = format!("{}", super::API_BASE);
    assert_eq!(rendered, expected);
    assert!(!rendered.ends_with('/'));
    assert_eq!(
        super::normalize_api_origin("https://api.example.org"),
        "https://api.example.org"
    );
    assert_eq!(
        super::normalize_api_origin("https://api.example.org/"),
        "https://api.example.org"
    );
    assert_eq!(
        super::normalize_api_origin("https://api.example.org///"),
        "https://api.example.org"
    );
    // オリジンのみの判定境界（const アサーションの実行時確認）。
    #[cfg(not(feature = "dev-console"))]
    assert!(super::is_https_non_local_origin("https://api.example.org"));
    #[cfg(not(feature = "dev-console"))]
    assert!(super::is_https_non_local_origin(
        "https://api.example.org:8443"
    ));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin("http://api.example.org"));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin(
        "https://api.example.org/v1"
    ));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin(
        "https://api.example.org/?key=1"
    ));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin(
        "https://api.example.org#top"
    ));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin(
        "https://user@api.example.org"
    ));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin("https://127.0.0.1:8443"));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin("https://[::1]:8443"));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin("https://0.0.0.0"));
    #[cfg(not(feature = "dev-console"))]
    assert!(!super::is_https_non_local_origin("https://LOCALHOST"));
}

/// 監視イベントは event 名と count だけを持ち、サーバーの範囲 1..=1000 を守る。
#[test]
fn public_stats_freshness_pure_comparison() {
    let max = super::PUBLIC_STATS_FRESHNESS_MAX_AGE_MS;
    // server_now が有効で generated が 16 分前 → stale。
    let now = 1_000_000.0;
    assert!(super::is_stale_seconds(
        now - 16.0 * 60.0 * 1000.0,
        now,
        max
    ));
    // 両方現在 → fresh。
    assert!(!super::is_stale_seconds(now, now, max));
    // 境界ちょうど（15分）は stale ではない（> 比較）。
    assert!(!super::is_stale_seconds(now - max, now, max));
    // generated 不正は誤検知回避で false。
    assert!(!super::is_stale_seconds(f64::NAN, now, max));
}

#[test]
fn client_event_payload_is_minimal_and_clamped() {
    // OIL_CLIENT_METRICS=0 のビルドでは全件 None（ui_error 側と同じ契約）。
    if !super::CLIENT_METRICS_ENABLED {
        assert_eq!(super::client_event_payload(0), None);
        assert_eq!(super::client_event_payload(1), None);
        assert_eq!(super::client_event_payload(7), None);
        return;
    }
    // 0 件は送信しない。
    assert_eq!(super::client_event_payload(0), None);
    assert_eq!(
        super::client_event_payload(1).as_deref(),
        Some(r#"{"event":"neutralized_url","count":1}"#)
    );
    assert_eq!(
        super::client_event_payload(7).as_deref(),
        Some(r#"{"event":"neutralized_url","count":7}"#)
    );
    // 上限を超えた分はクランプして送る。
    assert_eq!(
        super::client_event_payload(1000).as_deref(),
        Some(r#"{"event":"neutralized_url","count":1000}"#)
    );
    assert_eq!(
        super::client_event_payload(1001).as_deref(),
        Some(r#"{"event":"neutralized_url","count":1000}"#)
    );
    assert_eq!(
        super::client_event_payload(usize::MAX).as_deref(),
        Some(r#"{"event":"neutralized_url","count":1000}"#)
    );

    // URL 本文・IP・User-Agent 等の機微情報は一切含めない。
    let payload = super::client_event_payload(2).expect("nonzero count");
    let value: serde_json::Value = serde_json::from_str(&payload).expect("valid json");
    assert_eq!(value.as_object().map(|obj| obj.len()), Some(2));
    assert_eq!(value["event"], "neutralized_url");
    assert_eq!(value["count"], 2);
    for key in [
        "url",
        "destination",
        "ip",
        "ip_address",
        "user_agent",
        "user-agent",
    ] {
        assert!(value.get(key).is_none(), "{key} must not be sent");
    }
}

/// 同一の描画ソースは 1 度だけ送信し、別ソースは新たに送信する。
/// 実際の fetch は副作用なので、純粋判定の戻り値で送信回数を数える。
#[test]
fn neutralized_report_is_sent_once_per_render_source() {
    let markdown = "[bad](javascript:alert(1))";
    let other = "![img](data:text/html,alert)";

    let hash = super::markdown_source_hash(markdown);
    let other_hash = super::markdown_source_hash(other);
    // ハッシュは描画ソースに対して安定し、別ソースとは衝突しない。
    assert_eq!(hash, super::markdown_source_hash(markdown));
    assert_ne!(hash, other_hash);

    // 送信済みキーは本文 + CID 由来 scope。同一本文でも別 CID なら別送信、
    // 同一 scope の再描画は同じキーで抑制される。
    let key_a = super::neutralized_report_key(markdown, "cid-a");
    assert_eq!(key_a, super::neutralized_report_key(markdown, "cid-a"));
    assert_ne!(key_a, super::neutralized_report_key(markdown, "cid-b"));
    let mut reported = std::collections::HashSet::new();
    assert!(super::claim_report_source(&mut reported, key_a));
    assert!(!super::claim_report_source(&mut reported, key_a));
    assert!(super::claim_report_source(
        &mut reported,
        super::neutralized_report_key(markdown, "cid-b")
    ));

    let mut reported = super::ReportedSources::new();

    // 同じ markdown を2回描画しても件数と HTML は同じ。
    let (html1, count1) = super::render_markdown_with_neutralized_count(markdown);
    let (html2, count2) = super::render_markdown_with_neutralized_count(markdown);
    assert_eq!(count1, 1);
    assert_eq!(count2, count1);
    assert_eq!(html2, html1);

    // 初回だけ送信対象になり、2回目は除外される（再マウント相当）。
    assert!(super::claim_report_source(&mut reported, hash));
    assert!(!super::claim_report_source(&mut reported, hash));
    assert_eq!(reported.len(), 1);

    // 別の markdown なら新たに1回送信される（累計2回）。
    let (_, other_count) = super::render_markdown_with_neutralized_count(other);
    assert_eq!(other_count, 1);
    assert!(super::claim_report_source(&mut reported, other_hash));
    assert_eq!(reported.len(), 2);
    assert!(!super::claim_report_source(&mut reported, other_hash));
}

/// 危険 URL の件数が描画と同じパスで正しく集約されること。
#[test]
fn render_markdown_counts_neutralized_urls() {
    let (html, count) = super::render_markdown_with_neutralized_count(
        "[ok](https://example.com) [bad](javascript:alert(1)) ![img](data:text/html,alert) [rel](/chapter/1)",
    );
    assert_eq!(count, 2);
    assert!(html.contains("href=\"https://example.com\""));
    assert!(html.contains("href=\"/chapter/1\""));
    assert!(!html.contains("href=\"javascript:"));
    assert!(!html.contains("src=\"data:"));
    assert_eq!(html.matches("href=\"#\"").count(), 1);
    assert_eq!(html.matches("src=\"#\"").count(), 1);

    // 安全なリンク/img だけなら件数は 0（POST しない）。
    let (_, count) = super::render_markdown_with_neutralized_count(
        "[a](https://example.com) [b](../chapter/1) ![c](/img.png)",
    );
    assert_eq!(count, 0);

    // 参照リンク・実体参照・自動リンクも同じ経路で数える。
    let (_, count) = super::render_markdown_with_neutralized_count(
        "[ref][target] ![badge][badge-src] [entity](javascript&#58;alert%281%29)\n\n<data:text/html,alert>\n\n[target]: javascript:alert(1)\n[badge-src]: data:image/svg+xml,%3Csvg%20onload=alert%281%29%3E\n",
    );
    assert_eq!(count, 4);
}

#[test]
fn markdown_safe_link_schemes_and_relative_urls_are_preserved() {
    let rendered = super::render_markdown(
        "[secure](https://example.com) [email](mailto:user@example.com) [relative](../chapter/1) [fragment](#section)",
    );

    assert!(rendered.contains("href=\"https://example.com\""));
    assert!(rendered.contains("href=\"mailto:user@example.com\""));
    assert!(rendered.contains("href=\"../chapter/1\""));
    assert!(rendered.contains("href=\"#section\""));
    // mailto は link のみ許可。image として埋め込むと中立化される。
    assert!(!super::is_safe_markdown_url(
        "mailto:user@example.com",
        true
    ));
    let image = super::render_markdown("![x](mailto:user@example.com)");
    assert!(
        image.contains("src=\"#\""),
        "mailto image must be neutralized: {image}"
    );
}

/// 参照リンク定義・自動リンク・実体参照で難読化したスキームも中立化する。
/// これらはすべて `Tag::Link` / `Tag::Image` として解決されるため、
/// インライン記法と同じ検査を通る。
#[test]
fn markdown_reference_autolink_and_entity_schemes_are_neutralized() {
    let rendered = super::render_markdown(
        "[ref][target] ![badge][badge-src] [entity](javascript&#58;alert%281%29)\n\n<data:text/html,alert>\n\n[rel][chapter]\n\n[target]: javascript:alert(1)\n[badge-src]: data:image/svg+xml,%3Csvg%20onload=alert%281%29%3E\n[chapter]: /chapter/1\n",
    );

    assert!(!rendered.contains("href=\"javascript:"));
    assert!(!rendered.contains("href=\"data:"));
    assert!(!rendered.contains("src=\"data:"));
    // 参照リンク・実体参照リンク・自動リンクの3件が中立化される。
    assert_eq!(rendered.matches("href=\"#\"").count(), 3, "{rendered}");
    assert_eq!(rendered.matches("src=\"#\"").count(), 1, "{rendered}");
    assert!(rendered.contains("href=\"/chapter/1\""), "{rendered}");
}

#[test]
fn content_query_is_built_from_optional_filters() {
    assert_eq!(super::build_content_query("", "", "", false), "");
    assert_eq!(
        super::build_content_query("neon", "", "Novel", false),
        "?q=neon&type=Novel"
    );
    assert_eq!(
        super::build_content_query("a b&c", "日本", "", false),
        "?q=a%20b%26c&tag=%E6%97%A5%E6%9C%AC"
    );
    // お気に入り絞り込みは既存条件と併用できる。
    assert_eq!(
        super::build_content_query("neon", "city", "Illustration", true),
        "?q=neon&tag=city&type=Illustration&favorite_only=1"
    );
    assert_eq!(
        super::build_content_query("", "", "", true),
        "?favorite_only=1"
    );
}

/// R2-URL: 書き出したクエリを読み側が正しく復元できること。
/// 日本語・`&`・`favorite_only=1` を往復のカナリとして固定する。
#[test]
fn content_query_roundtrip_preserves_japanese_ampersand_and_favorite_only() {
    let expected = super::ContentQuery {
        q: "日本語 & 物語".to_string(),
        tag: "夏&祭".to_string(),
        content_type: "Novel".to_string(),
        favorite_only: true,
        cid: String::new(),
        report_cid: String::new(),
    };
    let query = super::build_content_query(
        &expected.q,
        &expected.tag,
        &expected.content_type,
        expected.favorite_only,
    );
    assert_eq!(
        query,
        "?q=%E6%97%A5%E6%9C%AC%E8%AA%9E%20%26%20%E7%89%A9%E8%AA%9E&tag=%E5%A4%8F%26%E7%A5%AD&type=Novel&favorite_only=1"
    );
    assert_eq!(super::parse_content_query(&query), expected);
    // UrlSearchParams で正規化した先頭 '?' 無しの形でも同じに読めること。
    assert_eq!(
        super::parse_content_query(query.trim_start_matches('?')),
        expected
    );
}

#[test]
fn content_query_parse_ignores_unknown_keys_and_accepts_valueless_flag() {
    assert_eq!(
        super::parse_content_query(""),
        super::ContentQuery::default()
    );
    let parsed = super::parse_content_query("?unknown=x&q=Neon&favorite_only&tag=urban");
    assert_eq!(parsed.q, "Neon");
    assert_eq!(parsed.tag, "urban");
    assert!(parsed.content_type.is_empty());
    // 値なしの favorite_only もフラグとして扱う（空値も同様）。
    assert!(parsed.favorite_only);
    assert!(super::parse_content_query("?favorite_only=").favorite_only);
}

/// canonical は parse→build の合成なので、適用済みの値へ再適用しても変わらない。
#[test]
fn canonical_content_query_is_idempotent() {
    let samples = [
        "",
        "?unknown=x",
        "?q=a&q=b",
        "?utm=1&type=Novel&bogus=2&q=hi&tag=city&favorite_only=1",
        "?q=a+b%26c&tag=%E6%97%A5%E6%9C%AC",
        "?favorite_only=0&favorite_only=1",
    ];
    for raw in samples {
        let once = super::canonical_content_query(raw);
        assert_eq!(
            super::canonical_content_query(&once),
            once,
            "raw={raw:?} の再適用で値が変わった"
        );
    }
    // build の出力は canonical の固定点でもある。
    let built = super::build_content_query("neon", "city", "Novel", true);
    assert_eq!(super::canonical_content_query(&built), built);
}

/// parse が「同じキーは最後の値を採用する」ことを canonical も維持する。
#[test]
fn canonical_content_query_keeps_last_value_for_duplicate_keys() {
    assert_eq!(super::canonical_content_query("?q=first&q=last"), "?q=last");
    assert_eq!(
        super::canonical_content_query("?tag=a&tag=b&q=x"),
        "?q=x&tag=b"
    );
    // フラグも最後の値が採用される（後勝ちで 0 なら条件なし）。
    assert_eq!(
        super::canonical_content_query("?favorite_only=1&favorite_only=0"),
        ""
    );
    assert_eq!(
        super::canonical_content_query("?favorite_only=0&favorite_only=1"),
        "?favorite_only=1"
    );
}

/// 未知キーは捨て、既知キーは build の順序へ正規化される。
#[test]
fn canonical_content_query_drops_unknown_keys_and_normalizes_order() {
    assert_eq!(super::canonical_content_query("?unknown=x"), "");
    assert_eq!(
        super::canonical_content_query("?utm=1&type=Novel&bogus=2&q=hi&tag=city&favorite_only=1"),
        "?q=hi&tag=city&type=Novel&favorite_only=1"
    );
    // 先頭 '?' が無い形も同じ結果になる。
    assert_eq!(
        super::canonical_content_query("tag=city&q=hi"),
        "?q=hi&tag=city"
    );
}

/// '+' は空白へ、percent escape はバイト列へ戻してから再エンコードされる。
#[test]
fn canonical_content_query_decodes_plus_and_percent_before_reencoding() {
    assert_eq!(super::canonical_content_query("?q=a+b%26c"), "?q=a%20b%26c");
    assert_eq!(
        super::canonical_content_query("?q=%E6%97%A5%E6%9C%AC"),
        "?q=%E6%97%A5%E6%9C%AC"
    );
    // 重複と '+' が混在しても最後の値が採用される。
    assert_eq!(super::canonical_content_query("?q=a+b&q=c+d"), "?q=c%20d");
}

/// cid はパスSegment として使うため `/` や `?` 等を percent-encode する。
#[test]
fn cid_is_percent_encoded_for_url_paths() {
    assert_eq!(super::url_encode("plain-cid_1"), "plain-cid_1");
    assert_eq!(super::url_encode("a/b c?d#e"), "a%2Fb%20c%3Fd%23e");
    assert_eq!(super::url_encode("日本語"), "%E6%97%A5%E6%9C%AC%E8%AA%9E");
}

#[test]
fn only_latest_generation_response_is_applied() {
    // 現在世代と一致する応答だけを採用する。
    assert!(super::should_apply_response(0, 0));
    assert!(super::should_apply_response(42, 42));
    assert!(super::should_apply_response(u64::MAX, u64::MAX));
    // 入力変化後に届いた古い応答（反応順が逆転したケース）は捨てる。
    assert!(!super::should_apply_response(2, 1));
    assert!(!super::should_apply_response(u64::MAX, 0));
    // 未来の世代も想定外なので採用しない。
    assert!(!super::should_apply_response(1, 2));
}

#[test]
fn search_debounce_delay_is_within_expected_range() {
    // 1 文字ごと GET を防ぐため、200〜300ms の範囲に収める。
    assert!((200..=300).contains(&super::SEARCH_DEBOUNCE_MS));
}

/// 一覧取得失敗の文言は固定値で、レスポンス本文や生エラーを含まないこと。
#[test]
fn dashboard_error_uses_only_fixed_phrases() {
    assert_eq!(
        super::CONTENT_INDEX_LOAD_ERROR,
        "Failed to load content index."
    );
    assert_eq!(
        super::CONTENT_INDEX_NETWORK_ERROR,
        "Network error loading content."
    );
    for message in [
        super::CONTENT_INDEX_LOAD_ERROR,
        super::CONTENT_INDEX_NETWORK_ERROR,
    ] {
        for leaked in [
            "SERVER_DETAIL_MUST_NOT_BE_SHOWN",
            "reqwest",
            "serde",
            "error sending request",
            "invalid type",
            "line 1 column",
        ] {
            assert!(
                !message.contains(leaked),
                "fixed phrase must not leak: {leaked}"
            );
        }
    }
}

#[test]
fn content_meta_html_escapes_user_supplied_fields() {
    let tags = vec![
        "<img src=x onerror=alert(1)>".to_string(),
        "safe & sound".to_string(),
    ];
    let html = super::render_content_meta_html(
        "<script>alert(1)</script>",
        "A & B \"quoted\" <tag>",
        &tags,
    );

    assert!(!html.contains("<script>"), "{html}");
    assert!(!html.contains("<img"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
    assert!(html.contains("&lt;img"), "{html}");
    assert!(html.contains("A &amp; B &quot;quoted&quot;"), "{html}");
    assert!(html.contains("#safe &amp; sound"), "{html}");
}

#[test]
fn content_meta_accepts_legacy_json_without_new_fields() {
    let meta: super::ContentMeta = serde_json::from_str(
        r#"{"cid":"c","checksum":"s","type":"Novel","status":"Approved","price":0}"#,
    )
    .unwrap();
    assert_eq!(meta.title, "");
    assert_eq!(meta.description, "");
    assert!(meta.tags.is_empty());
    assert!(!meta.is_favorite);
}

#[test]
fn content_meta_reads_is_favorite_from_current_json() {
    let meta: super::ContentMeta = serde_json::from_str(
        r#"{"cid":"c","checksum":"s","type":"Novel","status":"Approved","price":0,"is_favorite":true}"#,
    )
    .unwrap();
    assert!(meta.is_favorite);
}

#[test]
fn moderation_stats_json_matches_server_interface() {
    let stats: super::ModerationStats = serde_json::from_str(
        r#"{
            "generated_at":"2026-11-18T00:00:00Z",
            "totals":{"reports":3,"concluded":2,"approved":1,"rejected":1,"quorum_not_met":0,"bans":1,"unbans":0,"unpins":0},
            "monthly":[{"month":"2026-11","reports":3,"concluded":2,"approved":1,"rejected":1,"bans":1,"unbans":0,"unpins":0}]
        }"#,
    )
    .unwrap();
    assert_eq!(stats.generated_at, "2026-11-18T00:00:00Z");
    assert_eq!(stats.totals.reports, 3);
    assert_eq!(stats.totals.quorum_not_met, 0);
    assert_eq!(stats.totals.unpins, 0);
    assert_eq!(stats.monthly.len(), 1);
    assert_eq!(stats.monthly[0].month, "2026-11");
    assert_eq!(stats.monthly[0].bans, 1);

    // 旧サーバー互換と同じく、欠落フィールドは既定値で受け取る。
    let minimal: super::ModerationStats =
        serde_json::from_str(r#"{"generated_at":"2026-11-18T00:00:00Z"}"#).unwrap();
    assert_eq!(minimal.totals.reports, 0);
    assert!(minimal.monthly.is_empty());
}

#[test]
fn moderation_stats_html_escapes_server_supplied_strings() {
    let stats: super::ModerationStats = serde_json::from_str(
        r#"{
            "generated_at":"<img src=x onerror=alert(1)>",
            "totals":{"reports":1},
            "monthly":[{"month":"\"><script>alert(1)</script>","reports":1,"concluded":0,"approved":0,"rejected":0,"bans":0,"unbans":0,"unpins":0}]
        }"#,
    )
    .unwrap();
    let html = super::render_moderation_stats_html(&stats);

    assert!(!html.contains("<img"), "{html}");
    assert!(!html.contains("<script>"), "{html}");
    assert!(html.contains("&lt;img"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
    assert!(html.contains("&quot;&gt;"), "{html}");
    assert!(html.contains(">1</p>"), "{html}");
    assert!(html.contains("moderation-stats-totals"), "{html}");
    assert!(html.contains("moderation-stats-monthly"), "{html}");
}

#[test]
fn public_mod_stats_json_matches_server_interface() {
    let stats: super::PublicModerationStats = serde_json::from_str(
        r#"{
            "generated_at":"2026-11-18T00:00:00Z",
            "totals":{"reports":3,"concluded":2,"approved":1,"rejected":1,"quorum_not_met":0},
            "monthly":[{"month":"2026-11","reports":3,"concluded":2,"approved":1,"rejected":1}]
        }"#,
    )
    .unwrap();
    assert_eq!(stats.generated_at, "2026-11-18T00:00:00Z");
    assert_eq!(stats.totals.reports, 3);
    assert_eq!(stats.totals.quorum_not_met, 0);
    assert_eq!(stats.monthly.len(), 1);
    assert_eq!(stats.monthly[0].month, "2026-11");
    assert_eq!(stats.monthly[0].rejected, 1);

    // 全フィールド #[serde(default)] により、欠落フィールドは既定値で受け取る。
    let minimal: super::PublicModerationStats =
        serde_json::from_str(r#"{"generated_at":"2026-11-18T00:00:00Z"}"#).unwrap();
    assert_eq!(minimal.totals.reports, 0);
    assert!(minimal.monthly.is_empty());
}

#[test]
fn public_mod_stats_html_omits_moderation_actions_and_private_fields() {
    let stats: super::PublicModerationStats = serde_json::from_str(
        r#"{
            "generated_at":"2026-11-18T00:00:00Z",
            "totals":{"reports":3,"concluded":2,"approved":1,"rejected":1,"quorum_not_met":0},
            "monthly":[{"month":"2026-11","reports":3,"concluded":2,"approved":1,"rejected":1}]
        }"#,
    )
    .unwrap();
    let html = super::render_public_mod_stats_html(&stats);

    // 公開範囲外のモデレーション操作・個人情報は一切現れないこと。
    for forbidden in ["Bans", "Unbans", "Unpins", "reason", "cid", "user_hash"] {
        assert!(
            !html.contains(forbidden),
            "public html must not contain {forbidden:?}: {html}"
        );
    }
    // 公開ホワイトリストの5項目は描画されること。
    for allowed in [
        "Reports",
        "Concluded",
        "Approved",
        "Rejected",
        "Quorum Not Met",
    ] {
        assert!(
            html.contains(allowed),
            "public html must contain {allowed:?}: {html}"
        );
    }
    assert!(html.contains("public-mod-stats-totals"), "{html}");
    assert!(html.contains("public-mod-stats-monthly"), "{html}");
}

#[test]
fn public_mod_stats_html_escapes_server_supplied_strings() {
    let stats: super::PublicModerationStats = serde_json::from_str(
        r#"{
            "generated_at":"<img src=x onerror=alert(1)>",
            "totals":{"reports":1},
            "monthly":[{"month":"\"><script>alert(1)</script>","reports":1}]
        }"#,
    )
    .unwrap();
    let html = super::render_public_mod_stats_html(&stats);

    assert!(!html.contains("<img"), "{html}");
    assert!(!html.contains("<script>"), "{html}");
    assert!(html.contains("&lt;img"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
    assert!(html.contains("&quot;&gt;"), "{html}");
    assert!(html.contains(">1</p>"), "{html}");
}

#[test]
fn vote_feedback_uses_only_fixed_phrases() {
    // 成功通知は固定文言。
    assert_eq!(super::VOTE_NOTICE, "投票を記録しました。");
    // HTTP エラーはステータス番号のみを埋め込む固定文言。
    assert_eq!(
        super::vote_error_message(Some(403)),
        "投票に失敗しました (HTTP 403)."
    );
    assert_eq!(
        super::vote_error_message(Some(500)),
        "投票に失敗しました (HTTP 500)."
    );
    // ネットワークエラー（ステータスなし）も固定文言。生エラーは出さない。
    assert_eq!(
        super::vote_error_message(None),
        "Network error submitting vote."
    );
}
