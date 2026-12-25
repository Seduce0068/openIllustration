#[test]
fn reports_error_uses_only_fixed_phrases() {
    // 401 は再ログイン案内、403 は「運用者のみ」の中立文言へ分岐する（描画側の定数）。
    assert_eq!(super::REPORTS_UNAUTHORIZED, "再ログインが必要です。");
    assert_eq!(
        super::REPORTS_FORBIDDEN,
        "投票一覧は運用者のみ閲覧できます。"
    );
    assert_eq!(
        super::reports_error_message(Some(500)),
        "投票一覧の取得に失敗しました (HTTP 500)."
    );
    // ネットワークエラー（ステータスなし）も固定文言。生エラーは出さない。
    assert_eq!(
        super::reports_error_message(None),
        "Network error loading reports."
    );
    // JSON 解析失敗も解析エラーの詳細を含まない固定文言。
    assert_eq!(super::REPORTS_PARSE_ERROR, "投票一覧の解析に失敗しました。");
}

#[test]
fn stats_error_uses_only_fixed_phrases() {
    // 解析失敗・取得失敗の双方で固定文言のみを返す。
    let parse = super::stats_error_message(super::StatsFailure::Parse);
    let fetch = super::stats_error_message(super::StatsFailure::Fetch);
    assert_eq!(parse, "集計の解析に失敗しました。");
    assert_eq!(fetch, "集計の取得に失敗しました。");

    // 生エラーや機微情報（serde のフィールド名・解析位置・型情報、
    // reqwest のエラー本文等）が一切含まれないことを検証する。
    for message in [parse, fetch] {
        for leaked in [
            "SERVER_DETAIL_MUST_NOT_BE_SHOWN",
            "generated_at",
            "totals",
            "monthly",
            "expected",
            "invalid type",
            "missing field",
            "line 1 column",
            "reqwest",
            "serde",
            "error sending request",
            ": ",
        ] {
            assert!(
                !message.contains(leaked),
                "fixed phrase must not leak raw error details: {leaked}"
            );
        }
    }
}

#[test]
fn stats_forbidden_phrase_is_preserved_but_never_rendered_on_general_screen() {
    // 403 ではサーバー本文の文言をエコーせず、オプインボタンに紐付く
    // dedicated status の固定文言だけを案内する（パネルは開かない）。
    const FORBIDDEN: &str = "運用者権限が必要です";
    assert_eq!(FORBIDDEN, "運用者権限が必要です");
    assert_ne!(super::MOD_STATS_FORBIDDEN_MESSAGE, FORBIDDEN);
    for message in [
        super::stats_error_message(super::StatsFailure::Parse),
        super::stats_error_message(super::StatsFailure::Fetch),
    ] {
        assert_ne!(message, FORBIDDEN);
    }
}

#[test]
fn verification_badge_distinguishes_decode_failure_from_checksum_mismatch() {
    let badge = super::verification_badge_text;
    assert_eq!(badge(None, false, false), "○ PENDING");
    assert_eq!(badge(Some(true), false, false), "● VERIFIED");
    // デコード成功時は古い失敗フラグが残っていても VERIFIED。
    assert_eq!(badge(Some(true), true, false), "● VERIFIED");
    assert_eq!(badge(Some(false), false, false), "× COMPROMISED");
    assert_eq!(badge(Some(false), true, false), "× DECODE FAILED");
    // 取得失敗は改ざん検知ではなく専用バッジを出し、COMPROMISED を出さない。
    assert_eq!(badge(Some(false), false, true), "× LOAD FAILED");
    assert_eq!(badge(Some(false), true, true), "× LOAD FAILED");
    assert_eq!(badge(None, false, true), "× LOAD FAILED");
    assert_ne!(badge(Some(false), false, true), "× COMPROMISED");
}

/// HTTP エラー／バイナリ読取失敗では改ざん検知の文言を出さず、
/// 固定文言（＋ステータス番号のみ）を出すこと。
#[test]
fn content_load_error_uses_only_fixed_phrases() {
    let http = super::content_load_error_message(Some(404));
    let network = super::content_load_error_message(None);
    assert_eq!(http, "コンテンツの取得に失敗しました (HTTP 404).");
    assert_eq!(network, "コンテンツの取得に失敗しました。");

    for message in [&http, &network] {
        // 改ざん検知の文言・生エラー・サーバー本文を含まない。
        for leaked in [
            "COMPROMISED",
            "Integrity Breach",
            "checksum",
            "SERVER_DETAIL_MUST_NOT_BE_SHOWN",
            "reqwest",
            "serde",
            "invalid type",
            "error sending request",
            ": ",
        ] {
            assert!(
                !message.contains(leaked),
                "fixed phrase must not leak: {leaked}"
            );
        }
    }
}

#[test]
fn wasm_checksum_matches_common_crate() {
    let data = b"guild forensic payload";
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    hasher.update(data);
    let hex = hex::encode(hasher.finalize());
    assert!(common::verify_checksum(data, &hex));
}

/// INT-01: 改ざんされたコンテンツのチェックサム検知
#[test]
fn wasm_detects_tampered_content() {
    let original_data = b"original forensic content";
    let tampered_data = b"tampered forensic content";

    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    hasher.update(original_data);
    let original_checksum = hex::encode(hasher.finalize());

    // 改ざんされたデータは元のチェックサムと一致しない
    assert!(!common::verify_checksum(tampered_data, &original_checksum));

    // 正しいデータはチェックサムと一致する
    assert!(common::verify_checksum(original_data, &original_checksum));
}

/// R5-04: 解析失敗時に「0 件」成功表示へ落とさず固定文言を出すこと。
#[test]
fn export_parse_failure_uses_fixed_phrase_without_success_status() {
    assert_eq!(
        super::EXPORT_PARSE_ERROR,
        "エクスポート結果の解析に失敗しました。"
    );
    // version が数値でないため DataExport として読めないレスポンス。
    let invalid: serde_json::Value =
        serde_json::from_str(r#"{"version":"invalid","contents":[]}"#).unwrap();
    assert_eq!(
        super::export_status_message(&invalid).unwrap_err(),
        "エクスポート結果の解析に失敗しました。"
    );
    // 正常系は従来どおり件数入りの成功文言（export-status に出す値）。
    let valid: serde_json::Value =
        serde_json::from_str(r#"{"version":1,"sub":"s","contents":[{}]}"#).unwrap();
    assert_eq!(
        super::export_status_message(&valid).unwrap(),
        "エクスポート完了: 1 件のレコードをダウンロードしました。"
    );
}

/// R5-04: サーバーの共通インターフェースに合わせた全フィールドが読めること。
#[test]
fn data_export_deserializes_all_agreed_fields() {
    let json = r#"{
        "version": 1,
        "generated_at": "2026-11-18T00:00:00Z",
        "sub": "subject-hash",
        "users": [{"sub": "subject-hash"}],
        "contents": [{"cid": "c1"}],
        "favorites": [{"cid": "c1"}],
        "transactions": [],
        "signatures": [{}],
        "content_audit_log": [],
        "reports": [],
        "votes": [],
        "payment_orders": [],
        "governance_audit_log": [],
        "refresh_tokens": [{}],
        "revoked_subs": []
    }"#;
    let data: super::DataExport = serde_json::from_str(json).expect("valid export");
    assert_eq!(data.version, 1);
    assert_eq!(data.generated_at, "2026-11-18T00:00:00Z");
    assert_eq!(data.sub, "subject-hash");
    assert_eq!(data.contents.len(), 1);
    assert_eq!(data.record_count(), 5);
}

/// R5-04: フィールドが不足した旧レスポンスもデフォルトで受け取れること。
#[test]
fn data_export_defaults_missing_fields() {
    let data: super::DataExport = serde_json::from_str(r#"{"version":1,"sub":"s"}"#)
        .expect("partial export must still deserialize");
    assert_eq!(data.version, 1);
    assert_eq!(data.sub, "s");
    assert_eq!(data.generated_at, "");
    assert!(data.contents.is_empty());
    assert_eq!(data.record_count(), 0);
}

/// ダウンロード開始失敗時は JS 例外の詳細を出さず固定文言だけを表示する。
#[test]
fn download_start_error_message_is_fixed_phrase() {
    assert_eq!(
        super::download_start_error_message(),
        "ダウンロードの開始に失敗しました。"
    );
}

/// Blob／URL 生成を含む失敗文言が純粋な分類関数へ集約され、
/// 例外詳細・URL・機微値を含まない固定文言であることを検証する。
#[test]
fn download_stage_error_messages_are_fixed_phrases() {
    use super::DownloadFailureStage as Stage;
    let cases = [
        (Stage::Json, "エクスポートの JSON 生成に失敗しました。"),
        (Stage::Blob, "エクスポートの Blob 生成に失敗しました。"),
        (Stage::ObjectUrl, "ダウンロード URL の生成に失敗しました。"),
        (Stage::Window, "ブラウザの window が利用できません。"),
        (Stage::Document, "ブラウザの document が利用できません。"),
        (Stage::Anchor, "ダウンロード要素の生成に失敗しました。"),
        (Stage::Click, "ダウンロードの開始に失敗しました。"),
    ];
    for (stage, expected) in cases {
        let message = super::download_error_message(stage);
        assert_eq!(message, expected);
        for leaked in ["blob:", "http", "Error", "TypeError", "undefined"] {
            assert!(
                !message.contains(leaked),
                "must not echo JS details: {leaked}"
            );
        }
    }
}

/// 保存ファイル名の基底は固定値で、ユーザー入力から組み立てられないこと。
/// R2-P2-DOCS: generated_at 由来の世代付与と unknown フォールバックを同じ1件で検証する。
#[test]
fn export_filename_is_fixed_constant() {
    assert_eq!(super::EXPORT_FILENAME, "openillustration-export.json");
    assert_eq!(
        super::export_filename_from_generated_at("2026-11-18T00:00:00Z"),
        "openillustration-export-20261118T000000Z.json"
    );
    // 小数秒は秒精度へ丸める（サーバーは to_rfc3339() の小数秒を返す）。
    assert_eq!(
        super::export_filename_from_generated_at("2026-11-18T00:00:00.123456789Z"),
        "openillustration-export-20261118T000000Z.json"
    );
    // 欠落・不正・機微値は固定の unknown 接尾辞へ倒す（fail-closed）。
    let invalid_values = [
        "",
        "not-a-timestamp",
        "2026-11-18T00:00:00",
        "mock_sub_hash",
        "2026-11-18T00:00:00+00:00",
        // 範囲外の月日時分秒（fail-closed 契約）。
        "2026-13-01T00:00:00Z",
        "2026-01-01T24:00:00Z",
        "2026-01-01T23:60:00Z",
        "2026-01-01T23:59:60Z",
    ];
    for invalid in invalid_values {
        assert_eq!(
            super::export_filename_from_generated_at(invalid),
            "openillustration-export-unknown.json"
        );
    }
}

/// 通報は CID・理由が空（空白のみ含む）なら POST 前に止める。
#[test]
fn report_validation_rejects_blank_cid_and_reason() {
    assert_eq!(
        super::validate_report_input("", "理由"),
        Err("対象 CID を入力してください。")
    );
    assert_eq!(
        super::validate_report_input("   \n", "理由"),
        Err("対象 CID を入力してください。")
    );
    assert_eq!(
        super::validate_report_input("QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g", ""),
        Err("通報理由を入力してください。")
    );
    assert_eq!(
        super::validate_report_input("cid-123", " \t "),
        Err("通報理由を入力してください。")
    );
    assert!(super::validate_report_input("cid-123", "不正コンテンツ").is_ok());
}

/// 入力欄の maxlength はサーバーの受理範囲（CID 128 / 理由 2000）と一致する。
#[test]
fn report_input_maxlength_matches_server_limits() {
    assert_eq!(super::REPORT_CID_MAX_LEN, 128);
    assert_eq!(super::REPORT_REASON_MAX_LEN, 2000);
}

/// 投稿フォームの maxlength は common の UTF-8 バイト上限から導出されていること。
#[test]
fn upload_maxlength_constants_match_common_byte_limits() {
    assert_eq!(
        super::UPLOAD_TITLE_MAX_LEN as usize,
        common::MAX_CONTENT_TITLE_BYTES
    );
    assert_eq!(
        super::UPLOAD_DESCRIPTION_MAX_LEN as usize,
        common::MAX_CONTENT_DESCRIPTION_BYTES
    );
    // 10 タグ × 50 B + 区切りカンマ 9 個 = 509（既存の maxlength と同じ値）。
    assert_eq!(
        super::UPLOAD_TAGS_MAX_LEN as usize,
        common::MAX_CONTENT_TAGS * common::MAX_CONTENT_TAG_BYTES + (common::MAX_CONTENT_TAGS - 1)
    );
    assert_eq!(super::UPLOAD_TAGS_MAX_LEN, 509);
}

/// title は UTF-8 バイトで境界を判定する（日本語 66 文字 = 198 B / 67 文字 = 201 B）。
#[test]
fn metadata_byte_error_enforces_utf8_title_boundary() {
    let jp = "あ";
    assert_eq!(jp.len(), 3, "テスト前提: ひらがな1文字は UTF-8 3 バイト");
    let within = jp.repeat(66); // 198 B
    let over = jp.repeat(67); // 201 B
    assert_eq!(within.len(), 198);
    assert_eq!(over.len(), 201);
    assert_eq!(super::metadata_byte_error(&within, "", ""), None);
    assert_eq!(
        super::metadata_byte_error(&over, "", ""),
        Some(super::METADATA_BYTE_ERROR)
    );
    // バイト上限を超える入力値は固定文言へエコーされない。
    assert!(!super::METADATA_BYTE_ERROR.contains(over.as_str()));
}

/// description は UTF-8 バイトで境界を判定する（666 文字 = 1998 B / 667 文字 = 2001 B）。
#[test]
fn metadata_byte_error_enforces_utf8_description_boundary() {
    let within = "あ".repeat(666); // 1998 B
    let over = "あ".repeat(667); // 2001 B
    assert_eq!(within.len(), 1998);
    assert_eq!(over.len(), 2001);
    assert_eq!(super::metadata_byte_error("", &within, ""), None);
    assert_eq!(
        super::metadata_byte_error("", &over, ""),
        Some(super::METADATA_BYTE_ERROR)
    );
}

/// 各タグは UTF-8 バイトで境界を判定する（16 文字 = 48 B / 17 文字 = 51 B）。
#[test]
fn metadata_byte_error_enforces_utf8_tag_boundary() {
    let within = "あ".repeat(16); // 48 B
    let over = "あ".repeat(17); // 51 B
    assert_eq!(within.len(), 48);
    assert_eq!(over.len(), 51);
    assert_eq!(super::metadata_byte_error("", "", &within), None);
    assert_eq!(
        super::metadata_byte_error("", "", &over),
        Some(super::METADATA_BYTE_ERROR)
    );
}

/// タグの分割規則はサーバーの parse_tags_field と同じ（分割・空白除去・空要素除外）。
#[test]
fn metadata_byte_error_counts_tags_like_server_parser() {
    let ten = ["tag"; 10].join(",");
    let eleven = ["tag"; 11].join(",");
    assert_eq!(super::metadata_byte_error("", "", &ten), None);
    assert_eq!(
        super::metadata_byte_error("", "", &eleven),
        Some(super::METADATA_BYTE_ERROR)
    );
    // 空要素は個数に数えない（",,," は 0 個）。
    assert_eq!(super::metadata_byte_error("", "", " , , "), None);
    // 前後の空白は除去してからバイト数を数える。
    let padded = format!("  {}  ", "あ".repeat(16));
    assert_eq!(super::metadata_byte_error("", "", &padded), None);
}

/// 通報理由は UTF-8 バイトで境界を判定する（666 文字 = 1998 B / 667 文字 = 2001 B）。
#[test]
fn report_reason_byte_error_enforces_utf8_boundary() {
    let within = "あ".repeat(666); // 1998 B
    let over = "あ".repeat(667); // 2001 B
    assert_eq!(within.len(), 1998);
    assert_eq!(over.len(), 2001);
    assert_eq!(super::report_reason_byte_error(&within), None);
    assert_eq!(
        super::report_reason_byte_error(&over),
        Some(super::REPORT_REASON_BYTE_ERROR)
    );
    // 空文字は長さ上限の対象外（空の判定は validate_report_input が行う）。
    assert_eq!(super::report_reason_byte_error(""), None);
    assert!(!super::REPORT_REASON_BYTE_ERROR.contains(over.as_str()));
}

/// 0 件時の文言は条件の有無で切り替わり、条件なしは既存文言を維持する。
#[test]
fn content_empty_state_message_switches_on_active_filters() {
    assert_eq!(
        super::content_empty_state_message("", "", "", false),
        "承認済みコンテンツはありません。"
    );
    assert_eq!(
        super::content_empty_state_message("  ", "", "", false),
        "承認済みコンテンツはありません。"
    );
    for (q, tag, kind, favorite) in [
        ("neon", "", "", false),
        ("", "city", "", false),
        ("", "", "Novel", false),
        ("", "", "", true),
        ("  ", "  ", "  ", true),
    ] {
        assert_eq!(
            super::content_empty_state_message(q, tag, kind, favorite),
            "条件に一致するコンテンツはありません。"
        );
        assert!(super::search_filters_active(q, tag, kind, favorite));
    }
    assert!(!super::search_filters_active("", "", "", false));
}

/// canvas の aria-label は無題のときだけ cid 先頭 8 文字を添える。
#[test]
fn illustration_aria_label_uses_cid_prefix_when_title_blank() {
    let cid = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5A111g";
    assert_eq!(
        super::illustration_aria_label("", cid),
        "無題のイラスト (QmYwAPJz)"
    );
    assert_eq!(
        super::illustration_aria_label(" \n\t ", cid),
        "無題のイラスト (QmYwAPJz)"
    );
    // 8 文字に満たない cid やマルチバイトでもパニックせず文字単位で切る。
    assert_eq!(
        super::illustration_aria_label("", "abc"),
        "無題のイラスト (abc)"
    );
    assert_eq!(
        super::illustration_aria_label("", "あいうえおかきくけこ"),
        "無題のイラスト (あいうえおかきく)"
    );
    // タイトル非空なら既存の aria-label をそのまま維持する。
    assert_eq!(
        super::illustration_aria_label("Neon City", cid),
        "Neon City"
    );
    assert_eq!(super::illustration_aria_label("  Neon  ", cid), "  Neon  ");
}

/// 監視送信は "0" のときだけ止まり、未設定・他値は有効（既定継続）。
#[test]
fn client_metrics_enabled_disabled_by_zero_or_false() {
    assert_eq!(
        super::CLIENT_METRICS_ENABLED,
        super::metrics_enabled_from_env(option_env!("OIL_CLIENT_METRICS"))
    );
    assert!(super::metrics_enabled_from_env(None));
    assert!(super::metrics_enabled_from_env(Some("1")));
    assert!(super::metrics_enabled_from_env(Some("")));
    assert!(!super::metrics_enabled_from_env(Some("0")));
    assert!(!super::metrics_enabled_from_env(Some("false")));
    assert!(!super::metrics_enabled_from_env(Some("FALSE")));
}

/// ビルド設定に応じてペイロード作成が止まること。既定では既存契約を維持する。
#[test]
fn client_metrics_gate_controls_payload() {
    if super::CLIENT_METRICS_ENABLED {
        assert_eq!(
            super::client_event_payload(3).as_deref(),
            Some(r#"{"event":"neutralized_url","count":3}"#)
        );
    } else {
        assert_eq!(super::client_event_payload(3), None);
    }
}

/// クライアント例外イベントは event/count だけを持つ別イベントで、
/// URL・IP・User-Agent・例外メッセージを送らない（既存契約を維持）。
#[test]
fn ui_error_event_is_separate_and_minimal() {
    // 非 wasm の送信経路は no-op（コンパイル対象として残す）。
    super::report_ui_error(2);
    if !super::CLIENT_METRICS_ENABLED {
        assert_eq!(super::ui_error_payload(2), None);
        return;
    }
    assert_eq!(super::ui_error_payload(0), None);
    assert_eq!(
        super::ui_error_payload(2).as_deref(),
        Some(r#"{"event":"ui_error","count":2}"#)
    );
    assert_eq!(
        super::ui_error_payload(1001).as_deref(),
        Some(r#"{"event":"ui_error","count":1000}"#)
    );
    assert_ne!(super::ui_error_payload(2), super::client_event_payload(2));
    let payload = super::ui_error_payload(2).expect("nonzero count");
    let value: serde_json::Value = serde_json::from_str(&payload).expect("valid json");
    assert_eq!(value.as_object().map(|obj| obj.len()), Some(2));
    for key in [
        "url",
        "destination",
        "ip",
        "ip_address",
        "user_agent",
        "user-agent",
        "stack",
        "message",
    ] {
        assert!(value.get(key).is_none(), "{key} must not be sent");
    }
}

/// モック認証は fail-closed。"1" / "true"（大小文字無視）の明示指定のみ有効で、
/// 未設定・"0"・"false"・その他不正値はすべて無効とする。
#[test]
fn mock_auth_enabled_is_fail_closed() {
    assert_eq!(
        super::MOCK_AUTH_ENABLED,
        super::mock_auth_enabled_from_env(option_env!("OIL_MOCK_AUTH"))
    );
    assert!(super::mock_auth_enabled_from_env(Some("1")));
    assert!(super::mock_auth_enabled_from_env(Some("true")));
    assert!(super::mock_auth_enabled_from_env(Some("TRUE")));
    assert!(super::mock_auth_enabled_from_env(Some("True")));
    assert!(!super::mock_auth_enabled_from_env(None));
    assert!(!super::mock_auth_enabled_from_env(Some("")));
    assert!(!super::mock_auth_enabled_from_env(Some("0")));
    assert!(!super::mock_auth_enabled_from_env(Some("false")));
    assert!(!super::mock_auth_enabled_from_env(Some("FALSE")));
    assert!(!super::mock_auth_enabled_from_env(Some("yes")));
    assert!(!super::mock_auth_enabled_from_env(Some("2")));
    assert!(!super::mock_auth_enabled_from_env(Some(" 1 ")));
    assert!(!super::mock_auth_enabled_from_env(Some("true ")));
}

/// hash の先頭 `#` 有無・クエリ分離・ログイン正規化・未知 slug の倒し方を
/// 3 つの純粋関数で一括検証する（初回読込 / popstate / navigate で同じ契約）。
#[test]
fn hash_view_routing_normalizes_known_and_unknown_hashes() {
    // hash_view_token: 先頭 `#` は取り除き、`?` 以降のクエリは view に含めない。
    assert_eq!(super::hash_view_token("#upload?cid=QmFoo"), "upload");
    assert_eq!(super::hash_view_token("upload?cid=QmFoo"), "upload");
    assert_eq!(super::hash_view_token("#moderation"), "moderation");
    assert_eq!(super::hash_view_token("ledger"), "ledger");
    assert_eq!(super::hash_view_token("#unknown-slug"), "unknown-slug");
    assert_eq!(super::hash_view_token(""), "");

    // view_from_hash: 既知 view は維持し、login と未知 slug は dashboard へ正規化。
    assert_eq!(super::view_from_hash("#upload?cid=QmFoo"), "upload");
    assert_eq!(super::view_from_hash("upload"), "upload");
    assert_eq!(super::view_from_hash("#moderation"), "moderation");
    assert_eq!(super::view_from_hash("ledger"), "ledger");
    assert_eq!(super::view_from_hash("#login"), "dashboard");
    assert_eq!(super::view_from_hash("#unknown-slug"), "dashboard");
    assert_eq!(super::view_from_hash(""), "dashboard");

    // is_known_view_hash: ナビ対象だけ許容し、TOC の `#slug` 等は早期 return 対象。
    for known in [
        "#dashboard",
        "upload",
        "#upload?cid=QmFoo",
        "#moderation",
        "ledger",
        "#login",
    ] {
        assert!(super::is_known_view_hash(known), "known hash: {known}");
    }
    for unknown in ["#unknown-slug", "section-1", "", "#"] {
        assert!(
            !super::is_known_view_hash(unknown),
            "unknown hash: {unknown}"
        );
    }
}

/// sub 短縮は 8 文字を境界に省略記号を付け、
/// export_status_details は不正なペイロードを None として捨てる。
#[test]
fn export_status_details_handles_sub_boundary_and_invalid_payload() {
    // ちょうど 8 文字は省略なし、9 文字目があれば省略記号を付ける（文字単位）。
    assert_eq!(super::shorten_export_sub("abcdefgh"), "abcdefgh");
    assert_eq!(super::shorten_export_sub("abcdefghi"), "abcdefgh…");
    assert_eq!(
        super::shorten_export_sub("あいうえおかきく"),
        "あいうえおかきく"
    );
    assert_eq!(
        super::shorten_export_sub("あいうえおかきくけこ"),
        "あいうえおかきく…"
    );
    assert_eq!(super::shorten_export_sub(""), "");

    // 正常ペイロードは Some（host ビルドでは generated_at の生 ISO が返る）。
    let valid = serde_json::json!({"generated_at": "2026-11-18T00:00:00Z", "sub": "abcdefghi"});
    let details = super::export_status_details(&valid).expect("valid export payload");
    assert_eq!(details.0, "2026-11-18T00:00:00Z");
    assert_eq!(details.1, "abcdefgh…");

    // 型違反・配列・スカラーは DataExport へ変換できず None（fail-closed）。
    for invalid in [
        serde_json::json!([]),
        serde_json::json!({"version": "not-a-number"}),
        serde_json::json!({"generated_at": 123}),
        serde_json::json!("plain string"),
        serde_json::json!(null),
    ] {
        assert!(
            super::export_status_details(&invalid).is_none(),
            "invalid payload must be dropped: {invalid}"
        );
    }
}
