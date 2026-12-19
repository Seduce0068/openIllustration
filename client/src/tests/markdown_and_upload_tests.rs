use super::{anchor_fragments, heading_ids};

#[test]
fn should_refresh_requires_401_and_auth() {
    // 有効化済み: 401 かつ認証コンテキスト時のみ更新対象。
    assert!(super::should_refresh(401, true, false));
    // WWW-Authenticate が付いた 401 は refresh 対象外（固定文言へ委ねる）。
    assert!(!super::should_refresh(401, true, true));
    assert!(!super::should_refresh(401, false, false));
    // 403 / 5xx / 成功は再試行しない。
    assert!(!super::should_refresh(403, true, false));
    assert!(!super::should_refresh(500, true, false));
    assert!(!super::should_refresh(200, true, false));
}

#[test]
fn allows_retry_stops_after_one_refresh() {
    // 1 回目の 401 は refresh へ進む。
    assert!(super::allows_retry(401, false));
    // refresh 済みなら 2 回目の 401 はそのまま返す（無限ループしない）。
    assert!(!super::allows_retry(401, true));
    assert!(!super::allows_retry(403, false));
    assert!(!super::allows_retry(200, false));
}

#[test]
fn refresh_slot_single_flights_and_broadcasts_one_outcome() {
    let mut slot = super::RefreshSlot::new();
    // 最初の 401 だけがリーダーになり、他は待機者になる。
    assert!(slot.claim());
    assert!(!slot.claim());
    assert!(!slot.claim());
    assert!(slot.outcome().is_none(), "完了前は結果が無い");

    slot.complete(super::RefreshOutcome::Token("jwt-v2".to_string()));
    assert!(!slot.in_flight);
    assert_eq!(
        slot.outcome(),
        Some(super::RefreshOutcome::Token("jwt-v2".to_string()))
    );

    // 次の波では前回の結果がクリアされ、再びリーダーが 1 人だけ選ばれる。
    assert!(slot.claim());
    assert!(slot.outcome().is_none());
    assert!(!slot.claim());
    slot.complete(super::RefreshOutcome::Failed);
    assert_eq!(slot.outcome(), Some(super::RefreshOutcome::Failed));
}

#[test]
fn refresh_slot_epoch_mismatch_discards_stale_token() {
    // claim 後に logout/login で epoch を進めると、完了時の古い JWT は
    // REFRESHED_JWT へ書き戻されず Failed が配られる（旧セッション復活防止）。
    super::clear_refreshed_jwt();
    let mut slot = super::RefreshSlot::new();
    assert!(slot.claim());
    super::bump_refresh_epoch();
    let outcome = slot.complete(super::RefreshOutcome::Token("stale-jwt".to_string()));
    assert_eq!(outcome, super::RefreshOutcome::Failed);
    assert_eq!(slot.outcome(), Some(super::RefreshOutcome::Failed));
    assert!(
        super::REFRESHED_JWT.with(|slot| slot.borrow().is_none()),
        "stale token must not be written back"
    );
    super::clear_refreshed_jwt();
}

#[test]
fn refresh_slot_waker_is_registered_once_and_cleared_on_completion() {
    let mut slot = super::RefreshSlot::new();
    // Waker::noop() は will_wake が常に false のため、実際の Wake 実装を使う。
    struct NoopWake;
    #[allow(clippy::manual_noop_waker)]
    impl std::task::Wake for NoopWake {
        fn wake(self: std::sync::Arc<Self>) {}
    }
    let waker = std::task::Waker::from(std::sync::Arc::new(NoopWake));
    slot.register_waker(&waker);
    slot.register_waker(&waker);
    assert_eq!(slot.waiters.len(), 1, "同一 waker は二重登録しない");

    slot.complete(super::RefreshOutcome::Failed);
    assert!(
        slot.waiters.is_empty(),
        "完了時に待機者は全員起こされてクリアされる"
    );
}

#[test]
fn claim_submission_rejects_clicks_while_busy_and_recovers_after_release() {
    // アイドル時は最初のクリックで送信を開始する。
    let mut busy = false;
    assert!(super::claim_submission(busy));
    // 送信中の連打はすべて無視する（vote / report 共通の判定）。
    busy = true;
    assert!(!super::claim_submission(busy));
    assert!(!super::claim_submission(busy));
    // レスポンス処理後に解除されれば、次の試行を受け付ける。
    busy = false;
    assert!(super::claim_submission(busy));
}

#[test]
fn file_picker_activates_only_on_enter_or_space() {
    assert!(super::is_file_picker_activation_key("Enter"));
    assert!(super::is_file_picker_activation_key(" "));
    assert!(super::is_file_picker_activation_key("Spacebar"));
    assert!(!super::is_file_picker_activation_key("Escape"));
    assert!(!super::is_file_picker_activation_key("a"));
}

#[test]
fn favorite_error_message_uses_dedicated_401_text() {
    // R2-CLIENT-UX: lang 判定ヘルパの分類も既存テスト内で確認（tests131 不変）。
    for message in [
        "Network error updating favorite.",
        "Failed to update favorite (HTTP 500).",
        "Network error uploading content.",
        "Failed to upload content (HTTP 400).",
        "Network error submitting vote.",
        "Network error loading reports.",
        "Report failed.",
        // 漢字を含む中国語は日本語ではないため ja と判定しない（自由入力へは lang を付けない）。
        "这是一个中文测试。",
    ] {
        assert_eq!(super::error_lang(message), "en", "{message}");
    }
    for message in [
        "認証に失敗しました (HTTP 500).",
        "再ログインが必要です。",
        "コンテンツの取得に失敗しました (HTTP 500).",
        "投票に失敗しました (HTTP 500).",
        "投票一覧の取得に失敗しました。",
    ] {
        assert_eq!(super::error_lang(message), "ja", "{message}");
    }
    assert_eq!(
        super::favorite_error_message(Some(401)),
        "再ログインが必要です。"
    );
}

#[test]
fn favorite_error_message_keeps_existing_http_and_network_text() {
    assert_eq!(
        super::favorite_error_message(Some(500)),
        "Failed to update favorite (HTTP 500)."
    );
    assert_eq!(
        super::favorite_error_message(Some(403)),
        "Failed to update favorite (HTTP 403)."
    );
    assert_eq!(
        super::favorite_error_message(None),
        "Network error updating favorite."
    );
}

#[test]
fn upload_error_message_uses_dedicated_401_and_413_text() {
    assert_eq!(
        super::upload_error_message(Some(401)),
        "再ログインが必要です。"
    );
    assert_eq!(
        super::upload_error_message(Some(413)),
        "ERROR: File exceeds the 10 MiB limit."
    );
}

#[test]
fn upload_error_message_uses_http_status_and_network_text() {
    assert_eq!(
        super::upload_error_message(Some(500)),
        "Failed to upload content (HTTP 500)."
    );
    assert_eq!(
        super::upload_error_message(Some(400)),
        "Failed to upload content (HTTP 400)."
    );
    assert_eq!(
        super::upload_error_message(None),
        "Network error uploading content."
    );
}

#[test]
fn upload_error_message_never_leaks_raw_error_or_server_body() {
    // サーバー本文・生エラーの断片が全分岐で一切混入しないことを確認する。
    let leaked = [
        "Disallowed content type",
        "price must not exceed",
        "request body exceeds 10 MiB",
        "forced arrayBuffer failure",
        "reqwest",
        "TypeError",
        "panicked",
    ];
    for status in [Some(401), Some(413), Some(400), Some(500), None] {
        let message = super::upload_error_message(status);
        for fragment in leaked {
            assert!(
                !message.contains(fragment),
                "status={status:?} の文言に生エラー断片 {fragment:?} が含まれる: {message}"
            );
        }
    }
}

#[test]
fn price_parse_failure_keeps_previous_valid_value() {
    // parse 成功時は入力値をそのまま返す（0 / 上限超過も丸めない）。
    assert_eq!(super::parse_price_input("0"), Some(0));
    assert_eq!(super::parse_price_input("1"), Some(1));
    assert_eq!(super::parse_price_input("1000000"), Some(1_000_000));
    assert_eq!(super::parse_price_input("1000001"), Some(1_000_001));

    // 指数表記はブラウザの valueAsNumber と同じく受理（1e3 -> 1000）。
    assert_eq!(super::parse_price_input("1e3"), Some(1_000));
    assert_eq!(super::parse_price_input("1E6"), Some(1_000_000));

    // parse 失敗時は None。signal を更新しないため直前の有効値が保持される。
    let mut price = 100;
    for raw in [
        "",
        "-",
        "e",
        "1e",
        "abc",
        "1.5",
        "NaN",
        "inf",
        "999999999999999999999999",
    ] {
        assert_eq!(super::parse_price_input(raw), None, "raw={raw:?}");
        if let Some(value) = super::parse_price_input(raw) {
            price = value;
        }
        assert_eq!(price, 100, "raw={raw:?} で直前値が保持されていない");
    }
}

#[test]
fn price_range_error_is_fixed_text_without_raw_input() {
    // 範囲外は本番コンパイル対象の固定文言で拒否される（生入力値は混入しない）。
    for price in [i32::MIN, -1, 1_000_001, i32::MAX] {
        assert_eq!(
            super::price_range_error(price),
            Some(super::PRICE_RANGE_ERROR),
            "price={price}"
        );
    }
    // 生入力値（例: 1000001）は固定文言に混入しない。
    assert!(!super::PRICE_RANGE_ERROR.contains("1000001"));
    // 0 はサーバーと同じく受理（0 = 購入不可、E2E の 0 成功と整合）。
    for price in [0, 1, 100, 1_000_000] {
        assert_eq!(super::price_range_error(price), None, "price={price}");
    }
}

#[test]
fn markdown_headings_get_ids_for_h1_h2_h3() {
    let rendered = super::render_markdown("# Alpha\n\n## Beta\n\n### Gamma\n");
    assert!(rendered.contains("<h1 id=\"alpha\">"), "{rendered}");
    assert!(rendered.contains("<h2 id=\"beta\">"), "{rendered}");
    assert!(rendered.contains("<h3 id=\"gamma\">"), "{rendered}");
}

#[test]
fn toc_anchors_match_body_heading_ids() {
    let markdown = "# Alpha\n\n## Beta\n\n### Gamma\n\n## Delta\n";
    let body = super::render_markdown(markdown);
    let toc = super::render_toc(markdown);

    let expected = vec!["alpha", "beta", "gamma", "delta"];
    assert_eq!(heading_ids(&body), expected, "{body}");
    assert_eq!(anchor_fragments(&toc), expected, "{toc}");
    // TOC の全アンカーが本文の見出し id に存在すること（逆方向も確認）。
    for fragment in anchor_fragments(&toc) {
        assert!(body.contains(&format!("id=\"{fragment}\"")), "{body}");
    }
}

#[test]
fn cid_prefix_namespaces_heading_ids_and_toc_anchors() {
    let markdown = "# Alpha\n\n## Beta\n\n# Alpha\n";
    let cid_a = super::cid_scope_token("cid-alpha");
    let cid_b = super::cid_scope_token("cid-beta");
    assert_ne!(cid_a, cid_b);

    let expected_a = vec![
        format!("{cid_a}-alpha"),
        format!("{cid_a}-beta"),
        format!("{cid_a}-alpha-1"),
    ];
    let expected_b = vec![
        format!("{cid_b}-alpha"),
        format!("{cid_b}-beta"),
        format!("{cid_b}-alpha-1"),
    ];

    let ids_a = heading_ids(&super::render_markdown_scoped(markdown, &cid_a));
    let ids_b = heading_ids(&super::render_markdown_scoped(markdown, &cid_b));
    assert_eq!(ids_a, expected_a);
    assert_eq!(ids_b, expected_b);
    // 異なる cid なら同じ markdown でも id が衝突しない。
    assert!(ids_a.iter().all(|id| !ids_b.contains(id)));

    // 同じ cid なら再描画しても同じ id になる（アンカーの安定性）。
    assert_eq!(
        heading_ids(&super::render_markdown_scoped(markdown, &cid_a)),
        ids_a
    );

    // TOC の href も本文 id と同じ名前空間を使う。
    let toc_a = anchor_fragments(&super::render_toc_with_prefix(markdown, &cid_a));
    let toc_b = anchor_fragments(&super::render_toc_with_prefix(markdown, &cid_b));
    assert_eq!(toc_a, ids_a);
    assert_eq!(toc_b, ids_b);
    assert!(toc_a.iter().all(|f| !toc_b.contains(f)));
    assert_eq!(
        anchor_fragments(&super::render_toc_with_prefix(markdown, &cid_a)),
        toc_a
    );
}

#[test]
fn cid_scope_token_is_attribute_safe_and_stable() {
    let tricky = "a\"b<c>&d'e/f g";
    let token = super::cid_scope_token(tricky);
    let is_safe = |value: &str| {
        value
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
    };
    assert!(is_safe(&token), "属性に安全でない文字: {token}");
    assert_eq!(token, super::cid_scope_token(tricky));

    // 特殊文字だけの cid でもトークンは空にならず、他と衝突しない。
    let symbols = super::cid_scope_token("!!!");
    assert!(!symbols.is_empty());
    assert_ne!(symbols, super::cid_scope_token("???"));
    assert_ne!(symbols, token);

    // Unicode CID も属性安全なトークンになる（slug の Unicode 化と整合）。
    let unicode = super::cid_scope_token("日本語CID");
    assert!(
        is_safe(&unicode),
        "Unicode CID のトークンが安全でない: {unicode}"
    );
    assert_eq!(unicode, super::cid_scope_token("日本語CID"));

    // İ (U+0130) は小文字化で 'i' + 結合文字 U+0307 に展開される。
    // 展開結果を再フィルタするので結合文字は除去され、is_safe が保たれる。
    let dotted_i = super::cid_scope_token("İstanbul");
    assert!(
        is_safe(&dotted_i),
        "İ を含む CID のトークンが安全でない: {dotted_i}"
    );
    assert_eq!(dotted_i, super::cid_scope_token("İstanbul"));
    assert!(!dotted_i.contains('\u{0307}'), "{dotted_i}");

    // prefix を含む href にも生の特殊文字が混入しない。
    let toc = super::render_toc_with_prefix("# Alpha\n", &token);
    assert!(anchor_fragments(&toc).iter().all(|f| is_safe(f)), "{toc}");
}

#[test]
fn forensic_panel_id_is_unique_per_cid() {
    let a = super::forensic_panel_id(&super::cid_scope_token("cid-a"));
    let b = super::forensic_panel_id(&super::cid_scope_token("cid-b"));
    assert!(a.starts_with("forensic-timeline-"), "{a}");
    assert!(b.starts_with("forensic-timeline-"), "{b}");
    assert_ne!(a, b);
    assert_eq!(
        a,
        super::forensic_panel_id(&super::cid_scope_token("cid-a"))
    );
}

#[test]
fn duplicate_headings_get_sequential_slugs() {
    let markdown = "# Foo\n\n# Foo\n\n## Foo\n\n# foo\n";
    let slugs: Vec<String> = super::collect_headings(markdown)
        .iter()
        .map(|heading| heading.slug.clone())
        .collect();
    assert_eq!(slugs, vec!["foo", "foo-1", "foo-2", "foo-3"]);

    let body = super::render_markdown(markdown);
    for slug in &slugs {
        assert!(body.contains(&format!("id=\"{slug}\"")), "{body}");
    }
    assert_eq!(anchor_fragments(&super::render_toc(markdown)), slugs);
}

#[test]
fn heading_slugs_are_sanitized_against_injection() {
    // 危険文字・HTML は slug から除去され、属性を壊せない。
    // 日本語は Unicode 文字として残り、`section` には潰れない。
    assert_eq!(super::sanitize_heading_slug("A-B_C 123!"), "a-b_c123");
    assert_eq!(super::sanitize_heading_slug("日本語!!!"), "日本語");

    let markdown = "# <img src=x onerror=alert(1)>\n\n# \"quoted\" & symbols!!!\n";
    let headings = super::collect_headings(markdown);
    assert_eq!(headings[0].slug, "imgsrcxonerroralert1");
    assert_eq!(headings[1].slug, "quotedsymbols");

    let body = super::render_markdown(markdown);
    assert!(!body.contains("id=\"<"), "{body}");
    assert!(!body.contains("id=\"\""), "{body}");

    let toc = super::render_toc(markdown);
    assert_eq!(
        anchor_fragments(&toc),
        vec!["imgsrcxonerroralert1", "quotedsymbols"],
        "{toc}"
    );
    // TOC の表示名はエスケープされ、生タグとして出力されない。
    assert!(!toc.contains("<img"), "{toc}");
    assert!(toc.contains("&lt;img"), "{toc}");
    assert!(toc.contains("&amp;"), "{toc}");

    // 本番と同じ非空 prefix 経路でも見出し id / TOC href が属性を壊さない。
    let prefix = super::cid_scope_token("cid-a");
    let prefixed = super::collect_headings_with_prefix(markdown, &prefix);
    assert_eq!(prefixed.len(), 2);
    assert!(
        prefixed
            .iter()
            .all(|heading| heading.slug.starts_with(&format!("{prefix}-"))),
        "{prefixed:?}"
    );
    let prefixed_body = super::render_markdown_scoped(markdown, &prefix);
    assert!(
        prefixed_body.contains(&format!("id=\"{prefix}-")),
        "{prefixed_body}"
    );
    assert!(!prefixed_body.contains("id=\"<"), "{prefixed_body}");
    assert!(!prefixed_body.contains("id=\"\""), "{prefixed_body}");
    let prefixed_toc = super::render_toc_with_prefix(markdown, &prefix);
    assert!(
        anchor_fragments(&prefixed_toc)
            .iter()
            .all(|fragment| fragment.starts_with(&format!("{prefix}-"))),
        "{prefixed_toc}"
    );
}

#[test]
fn prefixed_render_with_xss_cid_cannot_break_html_attributes() {
    // 引用符・山括弧・& を含む cid を prefix にしても、本文の id と TOC の
    // href が属性を壊さない（本番の cid 名前空間経路の回帰テスト）。
    let cid = "a\"b<c>&d'e/f g";
    let prefix = super::cid_scope_token(cid);
    assert!(
        prefix
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_'),
        "危険な cid 由来の prefix: {prefix}"
    );
    let markdown = "# <img src=x onerror=alert(1)>\n\n# \"quoted\" & symbols!!!\n";

    let body = super::render_markdown_scoped(markdown, &prefix);
    assert!(!body.contains("<img"), "{body}");
    assert!(!body.contains("<script"), "{body}");
    assert!(!body.contains("id=\"\""), "{body}");

    let headings = super::collect_headings_with_prefix(markdown, &prefix);
    assert_eq!(headings.len(), 2);
    for heading in &headings {
        assert!(
            heading.slug.starts_with(&format!("{prefix}-")),
            "{heading:?}"
        );
        assert!(
            heading
                .slug
                .chars()
                .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_'),
            "属性に安全でない slug: {}",
            heading.slug
        );
        assert!(body.contains(&format!("id=\"{}\"", heading.slug)), "{body}");
    }

    let toc = super::render_toc_with_prefix(markdown, &prefix);
    let fragments = anchor_fragments(&toc);
    assert_eq!(fragments.len(), 2, "{toc}");
    assert!(
        fragments
            .iter()
            .all(|fragment| fragment.starts_with(&format!("{prefix}-"))),
        "{toc}"
    );
    assert!(!toc.contains("<img"), "{toc}");
    assert!(toc.contains("&lt;img"), "{toc}");
}

#[test]
fn unicode_heading_slugs_are_identifiable_and_attribute_safe() {
    use std::collections::HashMap;

    // 日本語見出しは `section` に潰れず、判別可能な slug を生成する。
    assert_eq!(super::sanitize_heading_slug("概要"), "概要");
    assert_eq!(
        super::sanitize_heading_slug("第1章 カタカナ"),
        "第1章カタカナ"
    );
    assert_eq!(super::sanitize_heading_slug("日本語!!!"), "日本語");

    // 大文字畳み込みは ASCII に限らない（`to_lowercase()` を使用）。
    assert_eq!(super::sanitize_heading_slug("ÄÖÜ"), "äöü");
    assert_eq!(super::sanitize_heading_slug("ABC-DEF_GHI"), "abc-def_ghi");

    // HTML 属性として危険な文字はことごとく除去される。
    assert_eq!(
        super::sanitize_heading_slug("a\"b'c<d>e&f g/h\\i\tj"),
        "abcdefghij"
    );
    let dangerous = super::sanitize_heading_slug("\"'<>&/ \u{0000}\u{200b}日本語");
    assert_eq!(dangerous, "日本語");
    for ch in ['"', '\'', '<', '>', '&', '/', ' ', '\t', '\n', '\r', '\0'] {
        assert!(!dangerous.contains(ch), "危険文字が残った: {ch:?}");
    }

    // すべて除去された場合だけ `section` にフォールバックする。
    assert_eq!(super::sanitize_heading_slug("\"'<>&/ \\"), "section");

    // 日本語見出しどうしも既存の連番機構で衝突しない。
    let mut used = HashMap::new();
    assert_eq!(super::assign_unique_slug("日本語", &mut used), "日本語");
    assert_eq!(super::assign_unique_slug("日本語", &mut used), "日本語-1");
}

#[test]
fn japanese_slug_does_not_collide_with_cid_prefixed_slug() {
    let markdown = "# 日本語\n\n## 概要\n";
    let token_a = super::cid_scope_token("bafy-first");
    let token_b = super::cid_scope_token("bafy-second");
    assert_ne!(token_a, token_b);

    let toc_a = super::render_toc_with_prefix(markdown, &token_a);
    let toc_b = super::render_toc_with_prefix(markdown, &token_b);
    let frags_a = anchor_fragments(&toc_a);
    let frags_b = anchor_fragments(&toc_b);

    // 日本語 slug は cid 接頭辞付きでも識別可能なまま残る。
    assert!(frags_a[0].ends_with("-日本語"), "{toc_a}");
    assert!(frags_b[1].ends_with("-概要"), "{toc_b}");
    // 異なる cid の名前空間どうしでフラグメントが衝突しない。
    assert!(frags_a.iter().all(|frag| !frags_b.contains(frag)));
}

#[test]
fn symbol_only_headings_fall_back_to_unique_section_slugs() {
    let markdown = "# !!!\n\n# ???\n";
    let slugs: Vec<String> = super::collect_headings(markdown)
        .iter()
        .map(|heading| heading.slug.clone())
        .collect();
    assert_eq!(slugs, vec!["section", "section-1"]);
}

/// 連番の記録状態まで含めて `foo` / `foo-1` / `foo-2` 系列を検証する。
#[test]
fn assign_unique_slug_records_next_suffix_per_base() {
    use std::collections::HashMap;

    let mut used = HashMap::new();
    assert_eq!(super::assign_unique_slug("Foo", &mut used), "foo");
    assert_eq!(used.get("foo"), Some(&1));
    assert_eq!(super::assign_unique_slug("foo", &mut used), "foo-1");
    assert_eq!(used.get("foo"), Some(&2));
    assert_eq!(super::assign_unique_slug("foo", &mut used), "foo-2");
    assert_eq!(used.get("foo"), Some(&3));

    // 明示的な `foo-1` が先に採番されても空きを飛ばして衝突しない。
    let mut used = HashMap::new();
    assert_eq!(super::assign_unique_slug("foo", &mut used), "foo");
    assert_eq!(super::assign_unique_slug("foo-1", &mut used), "foo-1");
    assert_eq!(super::assign_unique_slug("foo", &mut used), "foo-2");

    // 記号のみで base が空になる場合は `section` 系を維持。
    let mut used = HashMap::new();
    assert_eq!(super::assign_unique_slug("!!!", &mut used), "section");
    assert_eq!(super::assign_unique_slug("???", &mut used), "section-1");
}

/// 1 万件の同一見出しを時間計測なしで検証する（O(N²) 回帰テスト）。
/// slug が `a`, `a-1`, ... と連番で発行され、全件一意であることを確認する。
#[test]
fn ten_thousand_identical_headings_get_unique_sequential_slugs() {
    use std::collections::HashSet;

    const N: usize = 10_000;
    let markdown = "# a\n".repeat(N);
    let headings = super::collect_headings(&markdown);
    assert_eq!(headings.len(), N);

    let mut seen = HashSet::with_capacity(N);
    for (i, heading) in headings.iter().enumerate() {
        let expected = if i == 0 {
            "a".to_string()
        } else {
            format!("a-{i}")
        };
        assert_eq!(heading.slug, expected, "見出し {i} の slug");
        assert!(
            seen.insert(heading.slug.clone()),
            "slug が重複した: {}",
            heading.slug
        );
    }
    assert_eq!(seen.len(), N);

    // 実害のあった render_toc 経路でも同じ一意性が成り立つこと。
    let toc = super::render_toc(&markdown);
    let fragments = anchor_fragments(&toc);
    assert_eq!(fragments.len(), N);
    assert_eq!(fragments.into_iter().collect::<HashSet<_>>().len(), N);
}

#[test]
fn upload_media_type_prefers_browser_type_then_extension() {
    assert_eq!(super::upload_media_type("image/jxl", "a.bin"), "image/jxl");
    assert_eq!(
        super::upload_media_type("text/markdown", "a.bin"),
        "text/markdown"
    );
    assert_eq!(
        super::upload_media_type("text/x-markdown", "a.bin"),
        "text/markdown"
    );
    // ブラウザが JXL を認識しない場合の拡張子フォールバック。
    assert_eq!(super::upload_media_type("", "a.jxl"), "image/jxl");
    assert_eq!(
        super::upload_media_type("application/octet-stream", "a.JXL"),
        "image/jxl"
    );
    assert_eq!(super::upload_media_type("", "a.md"), "text/markdown");
    assert_eq!(super::upload_media_type("", "a.markdown"), "text/markdown");
    assert_eq!(super::upload_media_type("", "a.txt"), "text/markdown");
    // 不明な形式は空を返し、サーバー側で fail-closed に拒否される。
    assert_eq!(super::upload_media_type("", "a.zip"), "");
}
