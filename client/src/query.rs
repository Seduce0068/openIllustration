use std::fmt::Write as _;
use wasm_bindgen::prelude::*;

/// テキストを HTML として安全に出力できる形にエスケープする（TOC の表示名用）。
pub(crate) fn escape_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// URL コンポーネント（クエリ値・パス Segment）を percent-encode する。
/// API のクエリ契約とブラウザ URL の両方で同じ符号化を使うための純粋実装。
/// 読み出し側は `parse_content_query`（同じく純粋関数）で往復を検証する。
pub(crate) fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// 既存クエリへ単一パラメータを追加する（空値は追加しない）。
/// 同じキーが既に存在しても末尾へ追加し、読み側の「最後の値を採用」規則で上書きする。
/// カード詳細／通報プリフィル用のキーは `/content` の検索条件とは分けて扱う。
pub(crate) fn append_query_param(base: &str, key: &str, value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return base.to_string();
    }
    let param = format!("{}={}", key, url_encode(value));
    if base.is_empty() {
        format!("?{param}")
    } else {
        format!("{base}&{param}")
    }
}

/// BROWSE の該当カードへ戻るディープリンクのクエリ（`#dashboard` と組み合わせる）。
pub(crate) fn card_link_query(cid: &str) -> String {
    append_query_param("", "cid", cid)
}

/// MODERATION の通報フォームをプリフィルするクエリ（`#moderation` と組み合わせる）。
pub(crate) fn report_prefill_query(cid: &str) -> String {
    append_query_param("", "report_cid", cid)
}

/// 省略可能な絞り込み条件から `/content` のクエリ文字列を組み立てる。
/// 空の条件は送らず、条件が無い場合は既存と同じ `/content` を返す。
/// `favorite_only` は値を取らないフラグで、他の条件と併用できる。
pub(crate) fn build_content_query(
    q: &str,
    tag: &str,
    content_type: &str,
    favorite_only: bool,
) -> String {
    let mut params = Vec::new();
    let q = q.trim();
    let tag = tag.trim();
    let content_type = content_type.trim();
    if !q.is_empty() {
        params.push(format!("q={}", url_encode(q)));
    }
    if !tag.is_empty() {
        params.push(format!("tag={}", url_encode(tag)));
    }
    if !content_type.is_empty() {
        params.push(format!("type={}", url_encode(content_type)));
    }
    if favorite_only {
        params.push("favorite_only=1".to_string());
    }
    if params.is_empty() {
        String::new()
    } else {
        format!("?{}", params.join("&"))
    }
}

/// 検索条件が1つでも有効かどうか（純粋判定）。`build_content_query` と同じ
/// trimming 規則を使い、0 件時の文言・クリアボタンの表示根拠にする。
pub(crate) fn search_filters_active(
    q: &str,
    tag: &str,
    content_type: &str,
    favorite_only: bool,
) -> bool {
    !q.trim().is_empty()
        || !tag.trim().is_empty()
        || !content_type.trim().is_empty()
        || favorite_only
}

/// 0 件時の文言。条件があれば案内を出し、条件なしなら既存文言を維持する（純粋関数）。
pub(crate) fn content_empty_state_message(
    q: &str,
    tag: &str,
    content_type: &str,
    favorite_only: bool,
) -> &'static str {
    if search_filters_active(q, tag, content_type, favorite_only) {
        "条件に一致するコンテンツはありません。"
    } else {
        "承認済みコンテンツはありません。"
    }
}

/// `url_encode` の逆変換。`+` を空白として扱い、妥当な percent escape だけを
/// バイト列へ戻す（不正な列はそのまま残す）。UTF-8 として読めない列は
/// lossy にするが、パニックは起こさない。
pub(crate) fn url_decode(input: &str) -> String {
    fn hex_value(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }

    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                if let (Some(high), Some(low)) =
                    (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
                {
                    out.push((high << 4) | low);
                    index += 3;
                } else {
                    out.push(b'%');
                    index += 1;
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// URL クエリから復元する検索条件。`build_content_query` の純粋な逆変換。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ContentQuery {
    pub(crate) q: String,
    pub(crate) tag: String,
    pub(crate) content_type: String,
    pub(crate) favorite_only: bool,
    /// BROWSE の該当カードを指すディープリンク用。`/content` の検索条件ではない。
    pub(crate) cid: String,
    /// MODERATION の通報フォームをプリフィルする CID。検索条件ではない。
    pub(crate) report_cid: String,
}

/// クエリ文字列（先頭の `?` は任意）から既知の 4 条件だけを読み出す。
/// 未知のキー・空の値は無視する。UI 側の `refresh_counter` / `search_submit`
/// は操作トリガーなので URL には含めず、ここでも復元しない。
pub(crate) fn parse_content_query(query: &str) -> ContentQuery {
    let mut parsed = ContentQuery::default();
    let body = query.strip_prefix('?').unwrap_or(query);
    for pair in body.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "q" => parsed.q = url_decode(value),
            "tag" => parsed.tag = url_decode(value),
            "type" => parsed.content_type = url_decode(value),
            // build_content_query は `favorite_only=1` を書き出す。値なしの
            // `favorite_only` もフラグとして受け取る（旧リンクの許容）。
            "favorite_only" => parsed.favorite_only = matches!(value, "" | "1"),
            "cid" => parsed.cid = url_decode(value),
            "report_cid" => parsed.report_cid = url_decode(value),
            _ => {}
        }
    }
    parsed
}

/// 生のクエリ文字列を `parse_content_query` → `build_content_query` の順に合成し、
/// 既知キーだけを残す正規形式へ変換する純粋関数。
/// `parse_content_query` の「同じキーは最後の値を採用する」意味を維持するため、
/// `UrlSearchParams::get`（先頭値を返す）は使わず、必ず parse を通す。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn canonical_content_query(raw: &str) -> String {
    let parsed = parse_content_query(raw);
    let mut query = build_content_query(
        &parsed.q,
        &parsed.tag,
        &parsed.content_type,
        parsed.favorite_only,
    );
    // ディープリンク用のキーは検索条件の後ろへ固定順で書き出す。
    query = append_query_param(&query, "cid", &parsed.cid);
    append_query_param(&query, "report_cid", &parsed.report_cid)
}

/// ブラウザの `location.search` を読み、`canonical_content_query` で正規化する。
/// 初回読み・popstate・navigate のすべてが同じ純粋関数を通るため意味が統一される。
/// non-wasm の単体テストでは検索条件を読まない（空文字を返す）。
pub(crate) fn current_content_query() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let Some(window) = web_sys::window() else {
            return String::new();
        };
        let Ok(search) = window.location().search() else {
            return String::new();
        };
        canonical_content_query(&search)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        String::new()
    }
}

/// テキスト入力（q/tag/type）から GET までのデバウンス間隔（ms）。
/// `favorite_only` 変更と refresh_counter（お気に入りトグルの成功通知）は
/// 即時取得とし、このデバウンスを適用しない（コメントは Dashboard 参照）。
pub(crate) const SEARCH_DEBOUNCE_MS: i32 = 250;

/// レスポンスを画面へ反映してよいかを判定する純粋ヘルパー。
/// 入力変化のたびに世代を進めるため、最新世代の応答だけを採用する。
pub(crate) fn should_apply_response(current_generation: u64, response_generation: u64) -> bool {
    current_generation == response_generation
}

/// 実行中のデバウンスタイマー。ハンドルと Rust 側の Closure を保持し、
/// 次回の入力で `clearTimeout` と Closure の drop を行う。
pub(crate) struct PendingFetch {
    pub(crate) handle: Option<i32>,
    pub(crate) closure: Closure<dyn FnMut()>,
}
