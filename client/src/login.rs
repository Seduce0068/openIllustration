use crate::auth::fetch_with_timeout;
use crate::config::{
    API_BASE, LOGIN_IPV4_REQUIRED, LOGIN_PROGRESS, MOCK_AUTH_ENABLED,
    PRODUCTION_AUTH_NOT_IMPLEMENTED,
};
use crate::models::{Oid4vpRequest, VerifyResponse};
use crate::moderation_helpers::{BusyGuard, claim_submission};
use crate::ui::error_lang;
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use web_sys::RequestCredentials;

#[component]
pub(crate) fn Login<F>(on_success: F) -> impl IntoView
where
    F: Fn(String, String) + 'static + Clone,
{
    let (loading, set_loading) = signal(false);
    let (error, set_error) = signal(String::new());

    let do_login = move |_| {
        // 同期ガード: DOM の disabled 反映前に届く2回目のクリックもここで止める。
        // report / vote / favorite と同じ claim_submission + BusyGuard の方針。
        if !claim_submission(loading.get()) {
            return;
        }
        set_loading.set(true);
        set_error.set(String::new());
        let on_success = on_success.clone();
        spawn_local(async move {
            // 成否いずれの分岐でもスコープ離脱時の Drop で busy を解除する。
            let _release = BusyGuard(set_loading);
            // 開発用モック認証でも nonce を取得して単回消費のフローを通す。
            // 501（本番認証未実装）は固定文言を出して verify を送らず早期 return する。
            // それ以外の失敗は従来どおり verify を試み、表示するエラーは verify の結果で上書きする。
            // fetch_with_timeout を通し、通信停滞でも BusyGuard が解除されるようにする。
            let nonce = match async {
                let request = Request::post(&format!("{}/auth/login", API_BASE))
                    .build()
                    .map_err(|_| ())?;
                fetch_with_timeout(request).await.map_err(|_| ())
            }
            .await
            {
                Ok(response) if response.status() == 501 => {
                    set_error.set(PRODUCTION_AUTH_NOT_IMPLEMENTED.to_string());
                    return;
                }
                Ok(response) if response.ok() => match response.json::<Oid4vpRequest>().await {
                    Ok(request) => Some(request.nonce),
                    Err(_) => {
                        set_error.set("認証要求の解析に失敗しました。".to_string());
                        None
                    }
                },
                Ok(response) => {
                    set_error.set(format!("認証に失敗しました (HTTP {}).", response.status()));
                    None
                }
                Err(_) => {
                    set_error.set("ネットワークエラーが発生しました。".to_string());
                    None
                }
            };
            // リクエスト準備（URL / JSON シリアライズ）失敗で panic させず、
            // 既存の login-error 固定文言を role=alert で出し、ボタンを再活性化する。
            let Ok(request) = Request::post(&format!("{}/auth/verify", API_BASE))
                // verify 応答の Set-Cookie(refresh_token) をクロスオリジン本番でも保存する
                // （perform_refresh / logout と同じ credentials 契約）。
                .credentials(RequestCredentials::Include)
                .json(&serde_json::json!({
                    "presentation_token": "mock_token",
                    "nonce": nonce,
                    "birth_date": "2000-01-01",
                    "country_code": "JP"
                }))
            else {
                set_error.set("ネットワークエラーが発生しました。".to_string());
                return;
            };
            let res = fetch_with_timeout(request).await;

            match res {
                Ok(response) if response.ok() => match response.json::<VerifyResponse>().await {
                    Ok(data) if data.authorized => {
                        if let (Some(hash), Some(jwt)) = (data.user_hash, data.token) {
                            set_error.set(String::new());
                            on_success(hash, jwt);
                        } else {
                            set_error.set("認証情報が不足しています。".to_string());
                        }
                    }
                    Ok(_) => set_error.set("認証が許可されませんでした。".to_string()),
                    Err(_) => set_error.set("認証結果の解析に失敗しました。".to_string()),
                },
                Ok(response) if response.status() == 501 => {
                    set_error.set(PRODUCTION_AUTH_NOT_IMPLEMENTED.to_string());
                }
                // 403 は IPv4 回線からのアクセスを想定し、IPv6 要件だけを dedicated 文言で案内する。
                Ok(response) if response.status() == 403 => {
                    set_error.set(LOGIN_IPV4_REQUIRED.to_string());
                }
                Ok(response) => {
                    set_error.set(format!("認証に失敗しました (HTTP {}).", response.status()));
                }
                Err(_) => set_error.set("ネットワークエラーが発生しました。".to_string()),
            }
        });
    };

    view! {
        <div class="max-w-md mx-auto mt-20 border border-white/10 p-8 text-center">
            <h2 lang="ja" class="text-2xl font-bold mb-8 tracking-tighter italic">"本人確認が必要です。"</h2>
            <p lang="en" class="text-[10px] text-gray-500 mb-4 leading-relaxed">
                "IPv6 connection is required. If you are on an IPv4-only network, please switch to an IPv6-capable connection."
            </p>
            <p lang="en" class="text-[10px] text-gray-500 mb-8 leading-relaxed">
                "JPKI-BASED AGE AND IDENTITY VERIFICATION. PERSONAL DATA IS HASHED ONLY."
            </p>
            <Show when=move || MOCK_AUTH_ENABLED>
                <p data-testid="mock-auth-notice" lang="ja">"開発用モック認証（本番では利用できません）。"</p>
            </Show>
            <button lang="en" on:click=do_login disabled=loading
                aria-busy=move || if loading.get() { "true" } else { "false" }
                class="w-full py-4 border border-white hover:bg-white hover:text-black transition-all font-bold uppercase tracking-widest disabled:opacity-50">
                {move || if loading.get() { "VERIFYING..." } else { "CONNECT WITH JPKI" }}
            </button>
            // 送信中は dedicated role=status で進捗を告知する（既存の role=alert は失敗のみ）。
            <Show when=move || loading.get() fallback=|| ()>
                <p data-testid="login-progress" role="status" aria-live="polite"
                    lang=move || error_lang(LOGIN_PROGRESS) class="text-xs text-gray-400 mt-4">
                    {LOGIN_PROGRESS}
                </p>
            </Show>
            // 403 の IPv4 案内は dedicated role=alert で出し、サーバー本文や IP は出さない。
            <Show when=move || error.get() == LOGIN_IPV4_REQUIRED fallback=|| ()>
                <p role="alert" data-testid="login-ipv4-alert" lang=move || error_lang(LOGIN_IPV4_REQUIRED) class="text-xs text-red-500">
                    {LOGIN_IPV4_REQUIRED}
                </p>
            </Show>
            <Show when=move || !error.get().is_empty() && error.get() != LOGIN_IPV4_REQUIRED fallback=|| ()>
                <p role="alert" data-testid="login-error" lang=move || error_lang(&error.get()) class="text-xs text-red-500">
                    {move || error.get()}
                </p>
            </Show>
        </div>
    }
}
