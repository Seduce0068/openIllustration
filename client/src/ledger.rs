use crate::auth::api_fetch;
use crate::config::{API_BASE, RETRY_LATER_MESSAGE, format_local_datetime};
use crate::export::short_hash;
use crate::models::Transaction;
use crate::moderation_helpers::BusyGuard;
use crate::ui::{datetime_content, error_lang, retry_control};
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;

/// `/transactions` の取得失敗時に表示する固定文言。
/// レスポンス本文や生エラー（reqwest / serde_json）は機微情報を含み得るため出さない。
pub(crate) const LEDGER_ERROR: &str = "取引履歴の取得に失敗しました。";
/// 取得中に dedicated `role=status` で告知する固定文言（既存固定文言は変更しない）。
pub(crate) const LEDGER_LOADING: &str = "取引履歴を取得しています。";
/// `/transactions` が 401 のときだけ出す dedicated 固定文言。他のエラー文言は変更しない。
pub(crate) const LEDGER_UNAUTHORIZED: &str = "再ログインが必要です。";
/// 401 のときに LOG OUT からの再ログインを案内する dedicated 文言。
pub(crate) const LEDGER_RELOGIN_HINT: &str =
    "LOG OUT からログアウトし、再度 JPKI でログインしてください。";

#[component]
pub(crate) fn Ledger(token: String) -> impl IntoView {
    let (txs, set_txs) = signal(Vec::<Transaction>::new());
    // 取得失敗を明示する。失敗時は「NO_TRANSACTIONS_RECORDED」を出さず、
    // 固定文言のみを表示する。
    let (ledger_error, set_ledger_error) = signal(String::new());
    // 取得中は loading status を出し、空状態は取得完了後のみ描画する。
    let (loading, set_loading) = signal(false);
    // 共通の「再読み込み」ボタンから Effect を再加熱するためのトリガ。
    let (ledger_reload, set_ledger_reload) = signal(0u32);

    Effect::new(move |_| {
        let _ = ledger_reload.get();
        let token = token.clone();
        spawn_local(async move {
            // 再取得時に前回の失敗表示が残らないようにする。
            set_loading.set(true);
            let _release = BusyGuard(set_loading);
            set_ledger_error.set(String::new());
            match api_fetch(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::get(&format!("{}/transactions", API_BASE))
                        .header("Authorization", &format!("Bearer {}", jwt))
                },
                true,
            )
            .await
            {
                Ok(response) if response.ok() => match response.json::<Vec<Transaction>>().await {
                    Ok(data) => {
                        set_txs.set(data);
                        set_ledger_error.set(String::new());
                    }
                    Err(_) => {
                        // JSON 解析失敗: 詳細は出さず固定文言のみ表示する。
                        set_ledger_error.set(LEDGER_ERROR.to_string());
                    }
                },
                // 401 は dedicated 固定文言＋LOG OUT 案内へ切り替える。
                // 403 / 5xx / ネットワークエラーは従来の取得失敗文言を維持する。
                Ok(response) if response.status() == 401 => {
                    set_ledger_error.set(LEDGER_UNAUTHORIZED.to_string());
                }
                // 429 はレート制限専用文言＋共通の再読み込み導線を出す。
                Ok(response) if response.status() == 429 => {
                    set_ledger_error.set(RETRY_LATER_MESSAGE.to_string());
                }
                // HTTP エラー・ネットワークエラー: ステータスや本文、生エラーは出さない。
                _ => set_ledger_error.set(LEDGER_ERROR.to_string()),
            }
        });
    });

    view! {
        <div class="max-w-5xl mx-auto mt-12">
            <h2 lang="en" class="text-xl font-bold tracking-widest uppercase mb-8">"Forensic Transaction Ledger"</h2>
            <div lang="en" class="border border-amber-500/30 bg-amber-500/5 text-amber-300/90 text-[9px] p-3 mb-4 font-mono leading-relaxed">
                "LEGACY MOCK RECORDS — Written by the disabled mock support API. These entries are not proof of payment; JPYC settlement is not implemented."
            </div>
            <Show when=move || loading.get() fallback=|| ()>
                <p role="status" aria-live="polite" data-testid="ledger-loading"
                    lang=move || error_lang(LEDGER_LOADING) class="text-xs text-gray-400 mb-4">
                    {LEDGER_LOADING}
                </p>
            </Show>
            <Show when=move || !ledger_error.get().is_empty() && ledger_error.get() != LEDGER_UNAUTHORIZED fallback=|| ()>
                <p role="alert" data-testid="ledger-error" lang=move || error_lang(&ledger_error.get()) class="text-xs text-red-500 mb-4">
                    {move || ledger_error.get()}
                </p>
                {move || retry_control("ledger", {
                    let set_reload = set_ledger_reload;
                    move || set_reload.update(|n| *n += 1)
                })}
            </Show>
            // 401 のときだけ、dedicated role=status で固定文言＋LOG OUT 案内を出す。
            <Show when=move || ledger_error.get() == LEDGER_UNAUTHORIZED fallback=|| ()>
                <p data-testid="ledger-relogin" role="status" aria-live="polite"
                    lang=move || error_lang(LEDGER_UNAUTHORIZED) class="text-xs text-gray-400 mb-4">
                    {LEDGER_UNAUTHORIZED} {LEDGER_RELOGIN_HINT}
                </p>
            </Show>
            <div class="border border-white/10 overflow-hidden">
                <table class="w-full text-left text-[10px] font-mono">
                    <caption lang="ja">"取引履歴"</caption>
                    <thead class="bg-white/5 border-b border-white/10 uppercase tracking-tighter">
                        <tr>
                            <th lang="en" scope="col" class="p-4">"Date"</th>
                            <th lang="en" scope="col" class="p-4">"Sender (P2P)"</th>
                            <th lang="en" scope="col" class="p-4">"Receiver"</th>
                            <th lang="en" scope="col" class="p-4 text-right">"Amount"</th>
                            <th lang="en" scope="col" class="p-4">"Record_Hash"</th>
                        </tr>
                    </thead>
                    <tbody class="divide-y divide-white/5">
                        <For
                            each=move || txs.get()
                            key=|tx| tx.tx_id
                            children=move |tx| {
                                let sender_prefix = short_hash(&tx.sender_hash, 12);
                                let receiver_prefix = short_hash(&tx.receiver_hash, 12);
                                // 表示は整形済み日時、生 ISO は title 属性へ保持する。
                                let created_at = tx.created_at.clone();
                                let created_display = format_local_datetime(&tx.created_at);
                                let created_lang = error_lang(&created_display);
                                view! {
                                    <tr class="hover:bg-white/5 transition-colors">
                                        <th scope="row" class="p-4 text-gray-400" title=created_at lang=created_lang>{datetime_content(created_display)}</th>
                                        <td class="p-4 text-blue-400">{sender_prefix} "..."</td>
                                        <td class="p-4 text-green-400">{receiver_prefix} "..."</td>
                                        <td class="p-4 text-right font-bold">{tx.amount} " JPYC"</td>
                                        <td class="p-4 text-gray-400 text-[10px] break-all max-w-[200px]">{tx.tx_hash}</td>
                                    </tr>
                                }
                            }
                        />
                    </tbody>
                </table>
                // 取得が完了する前は空状態を出さない（読み込み中を「記録なし」と誤告知しない）。
                <Show when=move || !loading.get() && txs.get().is_empty() && ledger_error.get().is_empty() fallback=|| ()>
                    <div lang="en" class="p-12 text-center text-gray-400 italic">"NO_TRANSACTIONS_RECORDED"</div>
                </Show>
            </div>
        </div>
    }
}
