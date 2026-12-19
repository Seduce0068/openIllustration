use crate::config::{RETRY_BUTTON_LABEL, RETRY_STATUS_MESSAGE, UTC_LABEL};
use leptos::prelude::*;

/// エラー／進捗の**固定文言**の言語を判定し、要素の `lang` 属性へ渡す共通ヘルパ。
///
/// 契約: `role="alert"` / `role="status"` に限らず、動的・静的を問わず英文テキストを
/// 表示する要素は必ず `lang="en"` を宣言し、日本語テキストは `lang="ja"` を宣言する
/// （ルートの `lang="ja"` に依存した暗黙宣言は使わない）。固定の英文見出しや
/// 検証バッジ・種別バッジのような非ライブリージョンの英文もこの契約の対象であり、
/// 要素単位で言語を明示する。動的な文言はこのヘルパを経由して言語を決める。
/// 既存固定文言は一切変更しない。HTTP ステータス番号は判定に影響しない。
///
/// 適用範囲は固定文言のみに限定する。ユーザー由来の自由入力
/// （通報の `reason`／監査ログの `reason` 等）は言語を確定できないため、この
/// ヘルパを通さず要素へ `lang` を付けない。漢字だけを見て日本語と判定すると
/// 中国語等の漢字混在テキストを誤って `ja` と宣言してしまうため、判定根拠は
/// ひらがな／カタカナの有無に変更する。既存固定文言の `lang` 契約を壊さない
/// ため、漢字のみで構成される固定の `UTC_LABEL`（およびそれを含む整形日時）だけは
/// 例外的に `ja` を返す。
pub(crate) fn error_lang(message: &str) -> &'static str {
    if message.contains(UTC_LABEL)
        || message
            .chars()
            .any(|c| matches!(c, '\u{3040}'..='\u{30ff}'))
    {
        "ja"
    } else {
        "en"
    }
}

/// 整形済み日時の本文を描画する。UTC 明示ラベルだけを子要素で言語宣言し、
/// 不正 ISO の生文字列フォールバックではラベルを付けない（既存契約を維持）。
pub(crate) fn datetime_content(formatted: String) -> impl IntoView {
    let lang = error_lang(&formatted);
    match formatted.strip_suffix(UTC_LABEL) {
        Some(body) => view! {
            <span lang=lang>{body.to_string()}<span lang=error_lang(UTC_LABEL)>{UTC_LABEL}</span></span>
        }
        .into_any(),
        None => view! { <span lang=lang>{formatted}</span> }.into_any(),
    }
}

/// 取得失敗画面で共有する「再読み込み」ボタンと dedicated `role=status`。
/// `role=status` は操作案内の固定文言だけを告知し、エラー内容は呼び出し側の
/// `role=alert` に任せる（二重読み上げの防止）。レスポンス本文・生エラー・URL は
/// このコンポーネントへ渡さない。
pub(crate) fn retry_control(test_id: &'static str, on_retry: impl Fn() + 'static) -> impl IntoView {
    let container_id = format!("{test_id}-retry");
    let status_id = format!("{test_id}-retry-status");
    // 連打ガード: 1 操作 = 1 リクエストとし、自己誘発の 429 を防ぐ。
    let (retry_busy, set_retry_busy) = signal(false);
    view! {
        <div data-testid=container_id class="flex flex-wrap items-center gap-3 mb-4">
            <button type="button" lang=move || error_lang(RETRY_BUTTON_LABEL)
                aria-busy=move || if retry_busy.get() { "true" } else { "false" }
                on:click=move |_| {
                    if set_retry_busy
                        .try_update(|busy| std::mem::replace(busy, true))
                        .unwrap_or(false)
                    {
                        return;
                    }
                    // 同期トリガのみ（fetch Effect 側の generation guard が古い応答を捨てる）。
                    on_retry();
                    // 同一ハンドラの再入のみを抑止する。fetch 完了の検知は呼び出し側の
                    // generation guard に委ね、連続した別操作（E2E の段階遷移等）は即座に通す。
                    set_retry_busy.set(false);
                }
                class="px-3 py-1 border border-white/20 text-[10px] uppercase tracking-widest hover:bg-white/10">
                {RETRY_BUTTON_LABEL}
            </button>
            <p role="status" aria-live="polite" data-testid=status_id
                lang=move || error_lang(RETRY_STATUS_MESSAGE) class="text-xs text-gray-400">
                {RETRY_STATUS_MESSAGE}
            </p>
        </div>
    }
}
