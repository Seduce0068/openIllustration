#[cfg(target_arch = "wasm32")]
use crate::config::API_BASE;
use crate::config::{CLIENT_METRICS_ENABLED, UTC_LABEL, format_stats_generated_at};
use crate::models::{ModerationStats, PublicModerationStats};
use crate::query::escape_html_text;
use crate::ui::error_lang;
#[cfg(target_arch = "wasm32")]
use gloo_net::http::Request;
#[cfg(target_arch = "wasm32")]
use leptos::task::spawn_local;
use pulldown_cmark::{CowStr, Event, HeadingLevel, Parser, Tag, TagEnd};
#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;

/// 本文と TOC で共有する見出し情報。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeadingEntry {
    pub(crate) level: HeadingLevel,
    pub(crate) text: String,
    pub(crate) slug: String,
}

/// 一覧カードに表示するメタデータを組み立てる。
/// ユーザーが登録した値はすべて `escape_html_text` を通してから
/// `inner_html` へ渡す（属性・タグとして解釈されないようにする）。
pub(crate) fn render_content_meta_html(title: &str, description: &str, tags: &[String]) -> String {
    let mut html = String::new();
    let _ = writeln!(
        html,
        "<h3 class=\"text-sm font-bold tracking-wide text-white break-words\">{}</h3>",
        escape_html_text(title)
    );
    if !description.trim().is_empty() {
        let _ = writeln!(
            html,
            "<p class=\"mt-1 text-[10px] text-gray-400 leading-relaxed whitespace-pre-wrap break-words\">{}</p>",
            escape_html_text(description)
        );
    }
    if !tags.is_empty() {
        html.push_str("<div class=\"mt-2 flex flex-wrap gap-1\">");
        for tag in tags {
            let _ = write!(
                html,
                "<span class=\"text-[8px] border border-white/10 px-1 text-gray-400\">#{}</span>",
                escape_html_text(tag)
            );
        }
        html.push_str("</div>");
    }
    html
}

/// 透明性ダッシュボードの集計カードと月次表を組み立てる。
/// サーバー由来の文字列・数値はすべて `escape_html_text` を通してから
/// `inner_html` へ渡す（属性やタグとして解釈されないようにする）。
pub(crate) fn render_moderation_stats_html(stats: &ModerationStats) -> String {
    let mut html = String::new();
    // 表示は整形済み日時、生 ISO は title 属性へ保持する（監査日時と同じ契約）。
    let generated_at = format_stats_generated_at(&stats.generated_at);
    // UTC 明示ラベルだけを lang="ja" の子要素にする（書式は変更しない）。
    let generated_html = match generated_at.strip_suffix(UTC_LABEL) {
        Some(body) => format!(
            "{}<span lang=\"{}\">{}</span>",
            escape_html_text(body),
            error_lang(UTC_LABEL),
            escape_html_text(UTC_LABEL)
        ),
        None => escape_html_text(&generated_at),
    };
    let _ = writeln!(
        html,
        "<p data-testid=\"moderation-stats-generated-at\" lang=\"{}\" class=\"mb-4 text-[10px] text-gray-500\" title=\"{}\"><span lang=\"en\">GENERATED_AT: </span>{}</p>",
        error_lang(&generated_at),
        escape_html_text(&stats.generated_at),
        generated_html
    );

    let totals = [
        ("Reports", stats.totals.reports),
        ("Concluded", stats.totals.concluded),
        ("Approved", stats.totals.approved),
        ("Rejected", stats.totals.rejected),
        ("Quorum Not Met", stats.totals.quorum_not_met),
        ("Bans", stats.totals.bans),
        ("Unbans", stats.totals.unbans),
        ("Unpins", stats.totals.unpins),
    ];
    html.push_str(
        "<div data-testid=\"moderation-stats-totals\" class=\"grid grid-cols-2 md:grid-cols-4 gap-3\">",
    );
    for (label, value) in totals {
        let _ = writeln!(
            html,
            "<div class=\"border border-white/10 p-3\"><p lang=\"en\" class=\"text-[8px] uppercase tracking-widest text-gray-500\">{label}</p><p class=\"text-lg font-bold text-green-500\">{}</p></div>",
            escape_html_text(&value.to_string())
        );
    }
    html.push_str("</div>");

    html.push_str(
        "<table data-testid=\"moderation-stats-monthly\" class=\"w-full mt-6 text-left text-[10px] font-mono\">",
    );
    html.push_str("<caption lang=\"ja\">月次集計</caption>");
    html.push_str(
        "<thead lang=\"en\" class=\"border-b border-white/10 text-gray-400 uppercase\"><tr>\
         <th scope=\"col\" class=\"py-2 pr-4\">Month</th><th scope=\"col\" class=\"py-2 pr-4\">Reports</th>\
         <th scope=\"col\" class=\"py-2 pr-4\">Concluded</th><th scope=\"col\" class=\"py-2 pr-4\">Approved</th>\
         <th scope=\"col\" class=\"py-2 pr-4\">Rejected</th><th scope=\"col\" class=\"py-2 pr-4\">Bans</th>\
         <th scope=\"col\" class=\"py-2 pr-4\">Unbans</th><th scope=\"col\" class=\"py-2 pr-4\">Unpins</th></tr></thead>",
    );
    html.push_str("<tbody class=\"divide-y divide-white/5\">");
    for row in &stats.monthly {
        let _ = writeln!(
            html,
            "<tr><th scope=\"row\" class=\"py-2 pr-4 text-gray-300\">{}</th>\
             <td class=\"py-2 pr-4\">{}</td><td class=\"py-2 pr-4\">{}</td>\
             <td class=\"py-2 pr-4\">{}</td><td class=\"py-2 pr-4\">{}</td>\
             <td class=\"py-2 pr-4\">{}</td><td class=\"py-2 pr-4\">{}</td>\
             <td class=\"py-2 pr-4\">{}</td></tr>",
            escape_html_text(&row.month),
            escape_html_text(&row.reports.to_string()),
            escape_html_text(&row.concluded.to_string()),
            escape_html_text(&row.approved.to_string()),
            escape_html_text(&row.rejected.to_string()),
            escape_html_text(&row.bans.to_string()),
            escape_html_text(&row.unbans.to_string()),
            escape_html_text(&row.unpins.to_string()),
        );
    }
    html.push_str("</tbody></table>");
    if stats.monthly.is_empty() {
        html.push_str(
            "<p lang=\"ja\" class=\"mt-2 text-[9px] text-gray-400 italic\">月次集計はありません。</p>",
        );
    }
    html
}

/// 認証済み利用者向けの公開集計カードと月次表を組み立てる。
/// 運用者向けの `render_moderation_stats_html` とは異なり Bans / Unbans / Unpins 列は出さない。
/// サーバー由来の文字列・数値はすべて `escape_html_text` を通してから
/// `inner_html` へ渡す（属性やタグとして解釈されないようにする）。
pub(crate) fn render_public_mod_stats_html(stats: &PublicModerationStats) -> String {
    let mut html = String::new();
    // 表示は整形済み日時、生 ISO は title 属性へ保持する（監査日時と同じ契約）。
    let generated_at = format_stats_generated_at(&stats.generated_at);
    // UTC 明示ラベルだけを lang="ja" の子要素にする（書式は変更しない）。
    let generated_html = match generated_at.strip_suffix(UTC_LABEL) {
        Some(body) => format!(
            "{}<span lang=\"{}\">{}</span>",
            escape_html_text(body),
            error_lang(UTC_LABEL),
            escape_html_text(UTC_LABEL)
        ),
        None => escape_html_text(&generated_at),
    };
    let _ = writeln!(
        html,
        "<p data-testid=\"public-mod-stats-generated-at\" lang=\"{}\" class=\"mb-4 text-[10px] text-gray-500\" title=\"{}\"><span lang=\"en\">GENERATED_AT: </span>{}</p>",
        error_lang(&generated_at),
        escape_html_text(&stats.generated_at),
        generated_html
    );

    let totals = [
        ("Reports", stats.totals.reports),
        ("Concluded", stats.totals.concluded),
        ("Approved", stats.totals.approved),
        ("Rejected", stats.totals.rejected),
        ("Quorum Not Met", stats.totals.quorum_not_met),
    ];
    html.push_str(
        "<div data-testid=\"public-mod-stats-totals\" class=\"grid grid-cols-2 md:grid-cols-4 gap-3\">",
    );
    for (label, value) in totals {
        let _ = writeln!(
            html,
            "<div class=\"border border-white/10 p-3\"><p lang=\"en\" class=\"text-[8px] uppercase tracking-widest text-gray-500\">{label}</p><p class=\"text-lg font-bold text-green-500\">{}</p></div>",
            escape_html_text(&value.to_string())
        );
    }
    html.push_str("</div>");

    html.push_str(
        "<table data-testid=\"public-mod-stats-monthly\" class=\"w-full mt-6 text-left text-[10px] font-mono\">",
    );
    html.push_str("<caption lang=\"ja\">月次集計</caption>");
    html.push_str(
        "<thead lang=\"en\" class=\"border-b border-white/10 text-gray-400 uppercase\"><tr>\
         <th scope=\"col\" class=\"py-2 pr-4\">Month</th><th scope=\"col\" class=\"py-2 pr-4\">Reports</th>\
         <th scope=\"col\" class=\"py-2 pr-4\">Concluded</th><th scope=\"col\" class=\"py-2 pr-4\">Approved</th>\
         <th scope=\"col\" class=\"py-2 pr-4\">Rejected</th></tr></thead>",
    );
    html.push_str("<tbody class=\"divide-y divide-white/5\">");
    for row in &stats.monthly {
        let _ = writeln!(
            html,
            "<tr><th scope=\"row\" class=\"py-2 pr-4 text-gray-300\">{}</th>\
             <td class=\"py-2 pr-4\">{}</td><td class=\"py-2 pr-4\">{}</td>\
             <td class=\"py-2 pr-4\">{}</td><td class=\"py-2 pr-4\">{}</td></tr>",
            escape_html_text(&row.month),
            escape_html_text(&row.reports.to_string()),
            escape_html_text(&row.concluded.to_string()),
            escape_html_text(&row.approved.to_string()),
            escape_html_text(&row.rejected.to_string()),
        );
    }
    html.push_str("</tbody></table>");
    if stats.monthly.is_empty() {
        html.push_str(
            "<p lang=\"ja\" class=\"mt-2 text-[9px] text-gray-400 italic\">月次集計はありません。</p>",
        );
    }
    html
}

/// 見出しテキストから slug を作る。許可するのは Unicode の英数字・`-`・`_` のみで、
/// それ以外（HTML 属性を壊す `"`, `'`, `<`, `>`, `&`, 空白, 制御文字, `/` 等）は
/// すべて除去する（属性注入を防ぐ）。大文字は `to_lowercase()` で畳み、
/// すべて除去された場合は `section` を返す。
///
/// 属性値のエスケープは `escape_html_text`（TOC の href/表示名）と
/// pulldown-cmark（本文の id）に委譲し、ここでは URL エンコードしない。
pub(crate) fn sanitize_heading_slug(text: &str) -> String {
    let mut slug = String::new();
    for ch in text.chars() {
        // `-` / `_` と Unicode の英数字だけを許可する。引用符・山括弧・`&`・
        // 空白・制御文字・`/` 等は英数字ではないため許可リストから漏れ、
        // 属性注入の可能性を残さない。
        if ch == '-' || ch == '_' {
            slug.push(ch);
        } else if ch.is_alphanumeric() {
            // ASCII に限らない大文字畳み込み。İ のように複数文字へ展開される
            // 場合があるため、展開結果も英数字だけを通す。これにより U+0307
            // （結合文字）などが属性値へ混入するのを防ぐ。
            for lc in ch.to_lowercase() {
                if lc.is_alphanumeric() {
                    slug.push(lc);
                }
            }
        }
    }
    if slug.is_empty() {
        "section".to_string()
    } else {
        slug
    }
}

/// cid から DOM id / TOC アンカーの名前空間に使う属性安全なトークンを作る。
///
/// cid はサーバー由来の信頼できない値なので、そのまま属性へ埋め込まない。
/// `sanitize_heading_slug` で英数字（Unicode 含む）・`-`・`_` だけに正規化し、
/// さらに元の cid のハッシュを付与する。これにより引用符や `<` 等が属性を
/// 壊すことはなく、特殊文字だけの cid が同じトークンへ潰れることも防ぐ。
pub(crate) fn cid_scope_token(cid: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    cid.hash(&mut hasher);
    let normalized = sanitize_heading_slug(cid);
    format!("c{normalized}-{:x}", hasher.finish())
}

/// canvas の読み上げラベル（純粋関数）。無題（空白のみを含む）なら cid 先頭 8 文字を添える。
/// タイトル非空の場合は既存の aria-label を変えず、そのまま返す。
pub(crate) fn illustration_aria_label(title: &str, cid: &str) -> String {
    if title.trim().is_empty() {
        let prefix: String = cid.chars().take(8).collect();
        format!("無題のイラスト ({prefix})")
    } else {
        title.to_string()
    }
}

/// 監査パネルの DOM id。トグルの `aria-controls` と同じ値を使う。
pub(crate) fn forensic_panel_id(cid_token: &str) -> String {
    format!("forensic-timeline-{cid_token}")
}

/// 既に使われている slug と衝突しない一意の値を割り当てる。
/// 例: `foo`, `foo-1`, `foo-2`。
///
/// `used` は「使用済み slug → 次に試す連番」を保持する HashMap。
/// 初回は `foo` を採用して `used["foo"] = 1` を記録し、衝突時はその
/// 連番から `foo-1`, `foo-2` ... を試す。採番した slug も同じくキーとして
/// 記録するので、明示的な `foo-1` 見出しとの衝突も旧実装どおり回避できる。
/// 使用済み slug を先頭から走査する旧実装は同一見出しが並ぶと O(N²) だったが、
/// 連番を覚えることでならし O(1) で採番できる。
pub(crate) fn assign_unique_slug(base: &str, used: &mut HashMap<String, usize>) -> String {
    let base = sanitize_heading_slug(base);
    loop {
        match used.get(&base).copied() {
            None => {
                // 未使用の slug。次に試す連番 1 を記録して採用。
                used.insert(base.clone(), 1);
                return base;
            }
            Some(next) => {
                // 使用済み。記録された連番から順に空きを探す。
                used.insert(base.clone(), next + 1);
                let candidate = format!("{base}-{next}");
                if !used.contains_key(&candidate) {
                    // 生成した slug も使用済みとして記録する。
                    used.insert(candidate.clone(), 1);
                    return candidate;
                }
            }
        }
    }
}

/// Markdown を一度だけ解析し、見出しのレベル・表示名・一意 slug を集める。
/// `render_markdown` と `render_toc` の両方がこの純粋関数を使うため、
/// TOC のアンカーと本文の見出し id は必ず一致する。
///
/// `prefix` は cid 由来の名前空間トークン（空なら従来どおり）。採番そのものは
/// `assign_unique_slug` が担い、prefix は採番後の slug に連結するだけなので
/// 重複連番のならし O(1) ロジックは変わらない。
pub(crate) fn collect_headings_with_prefix(markdown: &str, prefix: &str) -> Vec<HeadingEntry> {
    let mut headings = Vec::new();
    let mut used = HashMap::new();
    let mut current: Option<(HeadingLevel, String)> = None;

    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                current = Some((level, String::new()));
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, text)) = current.take() {
                    let slug = assign_unique_slug(&text, &mut used);
                    // prefix 付与だけを追加。採番済み slug はそのまま使う。
                    let slug = if prefix.is_empty() {
                        slug
                    } else {
                        format!("{prefix}-{slug}")
                    };
                    headings.push(HeadingEntry { level, text, slug });
                }
            }
            // render_markdown と同じく生 HTML も文字列として扱う。
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => {
                if let Some((_, buf)) = current.as_mut() {
                    buf.push_str(&text);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, buf)) = current.as_mut() {
                    buf.push(' ');
                }
            }
            _ => {}
        }
    }
    headings
}

/// 既存の接頭辞なし版。単体テストと後方互換のために残す。
#[cfg(test)]
pub(crate) fn collect_headings(markdown: &str) -> Vec<HeadingEntry> {
    collect_headings_with_prefix(markdown, "")
}

/// `POST /metrics/client-events` に送る JSON 本文を組み立てる（純粋関数）。
///
/// サーバーの共通インターフェースに合わせ、`event` 名と `count` 以外は一切含めない。
/// URL 本文・IP・User-Agent は送らない。件数は 1..=1000 に収め、
/// 0 件のときは送信しない（`None`）ため `spawn_local` を起こさない。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn client_event_payload(count: usize) -> Option<String> {
    client_event_body("neutralized_url", count)
}

/// クライアント例外の観測用イベント。既存の中立化 URL イベントとは `event` 名だけが異なり、
/// `event` / `count` 以外（URL・IP・User-Agent・スタック・メッセージ）は一切送らない。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn ui_error_payload(count: usize) -> Option<String> {
    client_event_body("ui_error", count)
}

/// 監視ペイロードの共通組み立て。受け取るのは固定の event 名と件数だけ。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn client_event_body(event: &str, count: usize) -> Option<String> {
    // ビルド時に OIL_CLIENT_METRICS=0 が指定された場合は一切送信しない。
    if !CLIENT_METRICS_ENABLED {
        return None;
    }
    if count == 0 {
        return None;
    }
    // サーバー側の受け入れ範囲は 1..=1000。超過分は丸めて送る。
    let count = count.min(1000);
    Some(format!(r#"{{"event":"{event}","count":{count}}}"#))
}

/// 送信済みとして記録する描画ソース（markdown 本文のハッシュ）の集合。
///
/// `render_markdown` はリアクティブな owner を持たない自由関数なので
/// `StoredValue` は使えない。また再マウントをまたいで保持する必要があるため、
/// ページの寿命で生きる `thread_local` の `HashSet` を用いる（wasm は単一スレッド）。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) type ReportedSources = std::collections::HashSet<u64>;

#[cfg(target_arch = "wasm32")]
thread_local! {
    static REPORTED: RefCell<ReportedSources> = RefCell::new(ReportedSources::new());
}

/// 描画ソース（markdown 本文）を安定したハッシュへ変換する。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn markdown_source_hash(markdown: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    markdown.hash(&mut hasher);
    hasher.finish()
}

/// 中立化 URL 報告の送信済みキー。本文に CID 由来 scope を合わせることで、
/// 同一本文の別コンテンツが過小計上されないようにする（URL/scope 自体は送信しない）。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn neutralized_report_key(markdown: &str, scope: &str) -> u64 {
    markdown_source_hash(&format!("{scope}\0{markdown}"))
}

/// 送信済み記録に対する純粋判定。新規ソースなら `true`、既出なら `false`。
///
/// `HashSet::insert` の戻り値（新たに挿入されたか）をそのまま返すだけなので、
/// 副作用は集合の更新に限られ、実際の fetch は呼び出し側の副作用として扱う。
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn claim_report_source(reported: &mut ReportedSources, source_hash: u64) -> bool {
    reported.insert(source_hash)
}

/// ページ全体の送信済み記録を参照し、このソースが未送信なら記録して `true` を返す。
#[cfg(target_arch = "wasm32")]
pub(crate) fn should_report_source(source_hash: u64) -> bool {
    REPORTED.with(|reported| claim_report_source(&mut reported.borrow_mut(), source_hash))
}

/// 中立化した件数を監視用に 1 回だけ送信する。
///
/// 同じ描画ソースが再描画（画面の再マウント等）されたときは送信しない。
/// 描画をブロックしないよう `spawn_local` で非同期に送る。認証ヘッダは付けず、
/// 失敗しても画面にもコンソールにも何も出さない（機微情報をログに残さない）。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn report_neutralized_urls(_count: usize, _markdown: &str, _scope: &str) {
    // 非 wasm では送信経路が無いが、ビルド時フラグの判定はコンパイル対象に保つ。
    let _ = CLIENT_METRICS_ENABLED;
}

/// クライアント例外の件数だけを監視用に送信する（非 wasm では送信経路なし）。
#[cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
pub(crate) fn report_ui_error(_count: usize) {
    let _ = CLIENT_METRICS_ENABLED;
}

/// クライアント例外の件数だけを監視用に送信する。
/// 例外メッセージ・URL・IP・User-Agent はペイロードへ含めず、
/// 送信失敗も画面とコンソールには何も出さない。
#[cfg(target_arch = "wasm32")]
pub(crate) fn report_ui_error(count: usize) {
    if !CLIENT_METRICS_ENABLED {
        return;
    }
    let Some(payload) = ui_error_payload(count) else {
        return;
    };
    spawn_local(async move {
        if let Ok(request) = Request::post(&format!("{API_BASE}/metrics/client-events"))
            .header("Content-Type", "application/json")
            .body(payload)
        {
            let _ = request.send().await;
        }
    });
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn report_neutralized_urls(count: usize, markdown: &str, scope: &str) {
    // client_event_payload に渡す前にもガードし、送信経路を完全に止める。
    if !CLIENT_METRICS_ENABLED {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let Some(payload) = client_event_payload(count) else {
            return;
        };
        // 本文ハッシュだけだと同一本文の別コンテンツが過小計上されるため、
        // CID 由来のスコープもキーへ含める（URL 本文や CID 自体は送信しない）。
        let source_hash = neutralized_report_key(markdown, scope);
        if !should_report_source(source_hash) {
            return;
        }
        spawn_local(async move {
            if let Ok(request) = Request::post(&format!("{API_BASE}/metrics/client-events"))
                .header("Content-Type", "application/json")
                .body(payload)
            {
                // 監視用の副作用なので、HTTP エラーもネットワークエラーも握りつぶす。
                let _ = request.send().await;
            }
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // ネイティブの単体テストでは fetch を起こさない。送信判定は純粋関数側で検証する。
        let _ = (count, markdown);
    }
}

/// Markdown を HTML に変換し、中立化した URL の件数も返す（副作用のない純粋関数）。
///
/// 件数は同期的な描画の中で `Cell` に集約する。送信は `render_markdown` 側で
/// 描画完了後に 1 回だけ行うため、リンク/img ごとに POST することはない。
pub(crate) fn render_markdown_with_neutralized_count_scoped(
    markdown: &str,
    prefix: &str,
) -> (String, usize) {
    // 先に見出しを収集し、Start(Heading) の順に id を割り当てる。
    // id は pulldown-cmark の HTML レンダラがエスケープするため安全。
    let headings = collect_headings_with_prefix(markdown, prefix);
    let mut next_heading = 0usize;
    let neutralized = std::cell::Cell::new(0usize);
    let events = Parser::new(markdown).map(|event| match event {
        Event::Start(Tag::Heading {
            level,
            id: _,
            classes,
            attrs,
        }) => {
            let id = headings
                .get(next_heading)
                .map(|heading| CowStr::from(heading.slug.clone()));
            next_heading += 1;
            Event::Start(Tag::Heading {
                level,
                id,
                classes,
                attrs,
            })
        }
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Link {
            link_type,
            dest_url: if is_safe_markdown_url(&dest_url, false) {
                dest_url
            } else {
                neutralized.set(neutralized.get() + 1);
                "#".into()
            },
            title,
            id,
        }),
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Image {
            link_type,
            dest_url: if is_safe_markdown_url(&dest_url, true) {
                dest_url
            } else {
                neutralized.set(neutralized.get() + 1);
                "#".into()
            },
            title,
            id,
        }),
        Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
        event => event,
    });
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, events);
    (html, neutralized.get())
}

/// 既存の接頭辞なし版。単体テストと後方互換のために残す。
#[cfg(test)]
pub(crate) fn render_markdown_with_neutralized_count(markdown: &str) -> (String, usize) {
    render_markdown_with_neutralized_count_scoped(markdown, "")
}

pub(crate) fn render_markdown_scoped(markdown: &str, prefix: &str) -> String {
    let (html, neutralized_count) = render_markdown_with_neutralized_count_scoped(markdown, prefix);
    // 集約した件数を描画完了後に送る。同じ本文の再描画は送信側で除外される
    // （描画はブロックせず、HTML を返す契約は据え置き）。
    report_neutralized_urls(neutralized_count, markdown, prefix);
    html
}

/// 既存の接頭辞なし版。単体テストと後方互換のために残す。
#[cfg(test)]
pub(crate) fn render_markdown(markdown: &str) -> String {
    render_markdown_scoped(markdown, "")
}

/// 見出し一覧から TOC（アンカーリンクのリスト）を生成する。
/// リンク先は `collect_headings_with_prefix` が生成した `#slug` のみを使う。
/// `prefix` を渡すと本文の見出し id と同じ名前空間の href が生成される。
pub(crate) fn render_toc_with_prefix(markdown: &str, prefix: &str) -> String {
    let mut toc = String::new();
    for heading in collect_headings_with_prefix(markdown, prefix) {
        let indent = (heading.level as u32).saturating_sub(1) * 2;
        let _ = writeln!(
            toc,
            "<a class=\"block py-1 text-[10px] text-gray-400 hover:text-green-500 truncate\" style=\"padding-left:{}em\" href=\"#{}\">{}</a>",
            indent,
            escape_html_text(&heading.slug),
            escape_html_text(&heading.text),
        );
    }
    toc
}

/// 既存の接頭辞なし版。単体テストと後方互換のために残す。
#[cfg(test)]
pub(crate) fn render_toc(markdown: &str) -> String {
    render_toc_with_prefix(markdown, "")
}

/// Markdown links and images may only use web-safe schemes or relative destinations.
pub(crate) fn is_safe_markdown_url(destination: &str, image: bool) -> bool {
    // ASCII に限らず Unicode の空白・制御文字を拒否する。
    // これらを先頭に付けるとスキーム解析が外れ、ブラウザが javascript: を
    // 実行するバイパスになり得る（ZWSP / NBSP 等）。
    if destination
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return false;
    }

    // network-path reference（`//host/path`）や Windows UNC（`\\host\path`）は
    // スキームが無いため従来は無条件に安全とみなされていたが、ブラウザが
    // 現在のスキームを補完して外部ホストへ誘導し得るため拒否する。
    // URL パーサは `\` を `/` に正規化するため、混在形式も併せて拒否する。
    let mut leading = destination.chars().take(2);
    if matches!(leading.next(), Some('/' | '\\')) && matches!(leading.next(), Some('/' | '\\')) {
        return false;
    }

    let Some((scheme, _)) = destination.split_once(':') else {
        return true;
    };
    // `:` があるのにスキームが不正な場合は、相対 URL として扱わず拒否する
    // （fail-closed）。曖昧な文字列を安全とみなさない。
    if scheme.is_empty()
        || !scheme.bytes().enumerate().all(|(index, byte)| match byte {
            b'a'..=b'z' | b'A'..=b'Z' => true,
            b'0'..=b'9' | b'+' | b'.' | b'-' => index > 0,
            _ => false,
        })
    {
        return false;
    }

    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => true,
        "mailto" => !image,
        _ => false,
    }
}
