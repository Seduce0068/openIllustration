use crate::auth::{
    RefreshOutcome, bump_refresh_epoch, clear_refreshed_jwt, clear_session_active, current_jwt,
    current_refresh_epoch, fetch_with_timeout, mark_session_active, perform_refresh,
    register_shared_token, register_user_hash, session_restore_pending, set_shared_jwt,
};
use crate::config::{API_BASE, EventClosure};
use crate::dashboard::Dashboard;
use crate::export::short_hash;
use crate::ledger::Ledger;
use crate::login::Login;
use crate::moderation::Moderation;
use crate::query::{card_link_query, current_content_query, report_prefill_query};
use crate::routing::{
    LOGOUT_FAILED_MESSAGE, NavigateMode, is_known_view_hash, view_from_hash,
    warn_history_update_once, write_view_history,
};
use crate::ui::error_lang;
use crate::upload::Upload;
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::Cell;
use wasm_bindgen::prelude::*;
use web_sys::RequestCredentials;

#[component]
pub fn App() -> impl IntoView {
    let (view, set_view) = signal("login".to_string());
    let (user_hash, set_user_hash) = signal(None::<String>);
    let (token, set_token) = signal(None::<String>);
    // ログアウト API の失敗表示。ログイン画面でも見えるよう main 直下に描画する。
    let (logout_error, set_logout_error) = signal(String::new());

    // api_fetch が試行ごとに現在の JWT を読めるよう、App の signal を共有状態へ登録する。
    register_shared_token(token, set_token);
    // refresh 応答の user_hash を現在のログインユーザーと照合するためにも登録する。
    register_user_hash(user_hash);

    // 直接リンクの hash は「保留値」としてだけ保持する。未認証では従来どおり
    // login を表示し、認証成功後にこの値を適用する。
    let pending_view: StoredValue<&'static str> = StoredValue::new(
        web_sys::window()
            .and_then(|window| window.location().hash().ok())
            .map(|hash| view_from_hash(&hash))
            .unwrap_or("dashboard"),
    );

    // popstate で未知 hash（TOC の #slug 等）へ戻ったときに正規化する直前の既知 view。
    // タブ切替（Push）では更新せず、初期化・認証遷移（Replace）と既知 hash の
    // popstate のときだけ更新する。これにより TOC アンカーの履歴条目は、
    // その直前の既知 view（dashboard 等）へ正規化できる。
    let last_known_view: StoredValue<String> = StoredValue::new("dashboard".to_string());

    // ADR-0013 P4: リロード／PWA 起動時に HttpOnly refresh Cookie でセッションを復元する。
    // Effect を使わず直接 spawn_local することで、signal 更新による再実行を避ける。
    // 初期化時は user_hash が未確定のため、別ユーザー照合（join_refresh）は使わず
    // perform_refresh の応答 user_hash をそのまま採用する。失敗時は login を維持。
    if session_restore_pending() {
        let target_view = pending_view.get_value();
        // 開始時の epoch を捕捉し、完了時に一致しなければ logout/login の後続操作を尊重する。
        let restore_epoch = current_refresh_epoch();
        spawn_local(async move {
            let (outcome, refresh_hash) = perform_refresh().await;
            if current_refresh_epoch() != restore_epoch {
                return; // 復元中に logout/login が起きた → その結果を上書きしない。
            }
            if let (RefreshOutcome::Token(jwt), Some(hash)) = (outcome, refresh_hash) {
                clear_refreshed_jwt();
                set_user_hash.set(Some(hash));
                set_shared_jwt(Some(jwt.clone()));
                set_token.set(Some(jwt));
                set_view.set(target_view.to_string());
                last_known_view.set_value(target_view.to_string());
                let _ = write_view_history(
                    target_view,
                    &current_content_query(),
                    NavigateMode::Replace,
                );
            }
        });
    }

    // 全 view 遷移をここへ集約する。タブ切替だけ pushState、ログイン成功・
    // ログアウト・初期化は replaceState。検索条件（query）は current_content_query()
    // で正規化して埋め込み、未知キーを引き継がない。
    let navigate = move |next: &str, mode: NavigateMode| {
        // URL を先に組み、履歴 API の結果を保持する（view 更新より前）。
        // 失敗内容の JsValue は保持せず、警告は固定文言だけにする。
        // 生 search ではなく current_content_query() を埋め、未知キーを落とす。
        let history_result = write_view_history(next, &current_content_query(), mode);
        match mode {
            // タブ切替（Push）は履歴更新が成功したときだけ view を進める。
            // 失敗時は view を保ち、固定文言の警告を 1 回だけ出す。
            NavigateMode::Push => {
                if history_result.is_ok() {
                    set_view.set(next.to_string());
                } else {
                    warn_history_update_once();
                }
            }
            // 初期化・ログイン成功・ログアウト（Replace）は履歴の成否にかかわらず
            // set_view を維持し、失敗時だけ警告する。
            NavigateMode::Replace => {
                last_known_view.set_value(next.to_string());
                set_view.set(next.to_string());
                if history_result.is_err() {
                    warn_history_update_once();
                }
            }
        }
    };

    // 投票キューから BROWSE の該当カードへ戻るディープリンク。
    // 認証状態は触らず、投票前の本文・監査確認を同じセッションで行えるようにする。
    let open_content_from_report = move |cid: String| {
        let query = card_link_query(&cid);
        if write_view_history("dashboard", &query, NavigateMode::Push).is_ok() {
            set_view.set("dashboard".to_string());
        } else {
            warn_history_update_once();
        }
    };

    // ContentViewer の Report ボタンから MODERATION の通報フォームへ遷移する。
    // CID はクエリで渡し、Moderation 側がプリフィルする。
    let open_report_for_content = move |cid: String| {
        let query = report_prefill_query(&cid);
        if write_view_history("moderation", &query, NavigateMode::Push).is_ok() {
            set_view.set("moderation".to_string());
        } else {
            warn_history_update_once();
        }
    };

    // popstate では view だけを同期し、履歴をさらに操作しない。
    // Closure は Send + Sync でないため LocalStorage の StoredValue で保持し、
    // 既存タイマーと同じく on_cleanup で remove する。
    let popstate_listener: StoredValue<Option<EventClosure>, LocalStorage> =
        StoredValue::new_local(None);
    let popstate: EventClosure = Closure::new(move |_: web_sys::Event| {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Ok(hash) = window.location().hash() else {
            return;
        };
        // TOC の #slug 等、既知 view 以外の hash では「直前の既知 view」へ正規化する。
        // 未知 hash のまま view を放置すると、タブ切替後に戻ったときに URL と
        // 表示が食い違うため、既知 view が記録されていればそれへ戻す。
        if !is_known_view_hash(&hash) {
            let known = last_known_view.get_value();
            if known.is_empty() {
                return;
            }
            let next = if token.get_untracked().is_some() {
                known
            } else {
                "login".to_string()
            };
            set_view.set(next);
            return;
        }
        let next = if token.get_untracked().is_some() {
            view_from_hash(&hash)
        } else {
            "login"
        };
        last_known_view.set_value(next.to_string());
        set_view.set(next.to_string());
    });
    if let Some(window) = web_sys::window() {
        let _ =
            window.add_event_listener_with_callback("popstate", popstate.as_ref().unchecked_ref());
        popstate_listener.set_value(Some(popstate));
    }
    on_cleanup(move || {
        let mut taken = None;
        popstate_listener.update_value(|slot| taken = slot.take());
        if let (Some(listener), Some(window)) = (taken, web_sys::window()) {
            let _ = window
                .remove_event_listener_with_callback("popstate", listener.as_ref().unchecked_ref());
        }
    });

    // 初期化も replaceState。保留値は既に読んでいるため直接リンクは失われない。
    navigate("login", NavigateMode::Replace);

    // SPA のビュー切替に合わせてタブタイトルを更新する。文言はナビゲーションと同じ。
    // ログイン等ナビに無いビューは共通タイトルのみにする。window が取れない
    // non-wasm 環境では何もしない。
    Effect::new(move |_| {
        let label = match view.get().as_str() {
            "dashboard" => "BROWSE",
            "upload" => "UPLOAD",
            "moderation" => "MODERATION",
            "ledger" => "LEDGER",
            _ => "",
        };
        let title = if label.is_empty() {
            "OpenIllustration".to_string()
        } else {
            format!("{label} — OpenIllustration")
        };
        if let Some(document) = web_sys::window().and_then(|window| window.document()) {
            document.set_title(&title);
        }
    });

    // SPA のビュー切替後に本文へフォーカスを移す。ログイン成功・ログアウト・
    // タブ切替・popstate はいずれも set_view を通るため、この Effect 1つで
    // 全経路を同じ契約へ集約する。初回マウントは直前の view が無いため
    // フォーカスを奪わず、文字列が実際に変わったときだけ移す。
    let previous_view = Cell::new(None::<String>);
    Effect::new(move |_| {
        let current = view.get();
        let previous = previous_view.replace(Some(current.clone()));
        if !previous.is_some_and(|prev| prev != current) {
            return;
        }
        // main は常に DOM 上にあるため、動的ビューのマウントを待たずにフォーカスできる。
        if let Some(el) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|doc| doc.get_element_by_id("main-content"))
            .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = el.focus();
        }
    });

    let handle_login_success = move |hash: String, jwt: String| {
        mark_session_active();
        set_logout_error.set(String::new());
        set_user_hash.set(Some(hash));
        // 先に epoch を進め、前回セッションの in-flight refresh を無効化する。
        bump_refresh_epoch();
        // 共有 signal へ set する。refresh 成功時も同じ signal を通るため
        // api_fetch は常に最新の JWT を読める。
        clear_refreshed_jwt();
        set_shared_jwt(Some(jwt));
        // 保留しておいた直接リンクの hash を適用する（未認証では login のまま）。
        let target = pending_view.get_value();
        navigate(target, NavigateMode::Replace);
    };

    // ナビゲーションの LOG OUT から呼ぶ。トークン／ユーザー状態を破棄して
    // ログイン画面へ戻す。API の成否にかかわらず画面は必ずログインへ戻し、
    // 未認証（トークン無し／401 済み）でも安全なよう失敗はすべて無視する。
    let handle_logout = move |_| {
        // 新しい試行では前回の失敗告知を消す。
        set_logout_error.set(String::new());
        // 進行中の refresh を無効化し、完了後に旧 JWT が書き戻されるのを防ぐ。
        bump_refresh_epoch();
        // refresh 済みなら新 JWT（REFRESHED_JWT）を優先してサーバの新 sid を失効させる。
        // 旧 token signal を読むと refresh 後のログアウトで新セッションが残る。
        let token = current_jwt();
        clear_refreshed_jwt();
        clear_session_active();
        set_token.set(None);
        set_user_hash.set(None);
        // hash を #login へ replaceState（navigate 経由で履歴を汚さない）。
        navigate("login", NavigateMode::Replace);
        // トークンが無い場合は API を呼ばない。あっても 401／ネットワーク
        // エラーは握りつぶし、再ログイン導線を妨げない。
        if let Some(jwt) = token {
            spawn_local(async move {
                // 既存の /auth/logout 契約どおり Bearer でセッションを失効させる。
                let logout_request = Request::post(&format!("{API_BASE}/auth/logout"))
                    .header("Authorization", &format!("Bearer {}", jwt))
                    // refresh_token Cookie も送り、サーバ側でファミリを失効させる
                    // （api_fetch と同じ credentials 契約）。
                    .credentials(RequestCredentials::Include)
                    .build()
                    .ok();
                let result = match logout_request {
                    Some(request) => fetch_with_timeout(request).await,
                    None => Err(gloo_net::Error::JsError(gloo_utils::errors::JsError::from(
                        js_sys::Error::new("invalid logout request"),
                    ))),
                };
                // 画面遷移は成否にかかわらず既にログイン済み。失敗だけ dedicated
                // role=alert で告知し、生エラーやステータス本文は出さない。
                match result {
                    Ok(response) if response.ok() => {}
                    _ => set_logout_error.set(LOGOUT_FAILED_MESSAGE.to_string()),
                }
            });
        }
    };

    view! {
        <div class="min-h-screen bg-black text-white font-mono">
            <a href="#main-content"
                on:click=move |ev| {
                    // hash ベースの view 同期と衝突しないよう、hash は書き換えず
                    // main へ直接フォーカスする（WCAG 2.4.1）。
                    ev.prevent_default();
                    if let Some(el) = web_sys::window()
                        .and_then(|window| window.document())
                        .and_then(|doc| doc.get_element_by_id("main-content"))
                        .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
                    {
                        let _ = el.focus();
                    }
                }
                class="sr-only focus:not-sr-only focus:absolute focus:left-4 focus:top-4 focus:z-[60] focus:bg-white focus:px-4 focus:py-2 focus:text-black focus:font-bold">
                <span lang="ja">"本文へスキップ"</span>
            </a>
            <nav aria-label="メインナビゲーション" lang="ja" class="border-b border-white/10 p-4 flex justify-between items-center sticky top-0 bg-black z-50">
                <h1 lang="en" class="text-xl font-bold tracking-tighter">OPENILLUSTRATION / GUILD</h1>
                <Show when=move || view.get() != "login" fallback=|| ()>
                    <div class="flex gap-6 text-[10px] tracking-widest font-bold">
                        <a href="#dashboard" lang="en"
                            on:click=move |ev| {
                                ev.prevent_default();
                                navigate("dashboard", NavigateMode::Push)
                            }
                            aria-current=move || if view.get() == "dashboard" { Some("page") } else { None }
                            class=move || format!("hover:text-white transition-colors {}", if view.get() == "dashboard" { "text-white" } else { "text-gray-400" })>
                            "BROWSE"
                        </a>
                        <a href="#upload" lang="en"
                            on:click=move |ev| {
                                ev.prevent_default();
                                navigate("upload", NavigateMode::Push)
                            }
                            aria-current=move || if view.get() == "upload" { Some("page") } else { None }
                            class=move || format!("hover:text-white transition-colors {}", if view.get() == "upload" { "text-white" } else { "text-gray-400" })>
                            "UPLOAD"
                        </a>
                        <a href="#moderation" lang="en"
                            on:click=move |ev| {
                                ev.prevent_default();
                                navigate("moderation", NavigateMode::Push)
                            }
                            aria-current=move || if view.get() == "moderation" { Some("page") } else { None }
                            class=move || format!("hover:text-white transition-colors {}", if view.get() == "moderation" { "text-white" } else { "text-gray-400" })>
                            "MODERATION"
                        </a>
                        <a href="#ledger" lang="en"
                            on:click=move |ev| {
                                ev.prevent_default();
                                navigate("ledger", NavigateMode::Push)
                            }
                            aria-current=move || if view.get() == "ledger" { Some("page") } else { None }
                            class=move || format!("hover:text-white transition-colors {}", if view.get() == "ledger" { "text-white" } else { "text-gray-400" })>
                            "LEDGER"
                        </a>
                        <button lang="en" type="button" on:click=handle_logout
                            data-testid="logout-button"
                            class="text-gray-400 hover:text-white transition-colors">
                            "LOG OUT"
                        </button>
                        <span data-testid="user-hash" class="text-green-500 border border-green-500/20 px-2">
                            {move || user_hash.get().map(|h| short_hash(&h, 8).to_string()).unwrap_or_default()}
                        </span>
                    </div>
                </Show>
            </nav>

            <main id="main-content" tabindex="-1" class="container mx-auto p-4">
                // ログアウト API 失敗はログイン画面へ戻った後も dedicated role=alert で告知する。
                <Show when=move || !logout_error.get().is_empty() fallback=|| ()>
                    <p role="alert" data-testid="logout-error" lang=move || error_lang(&logout_error.get()) class="mb-4 text-xs text-red-500">
                        {move || logout_error.get()}
                    </p>
                </Show>
                {move || match view.get().as_str() {
                    "login" => view! { <Login on_success=handle_login_success /> }.into_any(),
                    "dashboard" => view! { <Dashboard token=token.get().unwrap_or_default() user_hash=user_hash.get().unwrap_or_default() on_report=open_report_for_content /> }.into_any(),
                    "upload" => view! { <Upload user_hash=user_hash.get().unwrap_or_default() token=token.get().unwrap_or_default() /> }.into_any(),
                    "moderation" => view! {
                        <Moderation token=token.get().unwrap_or_default() user_hash=user_hash.get().unwrap_or_default() on_open_content=open_content_from_report />
                    }.into_any(),
                    "ledger" => view! {
                        <Ledger token=token.get().unwrap_or_default() />
                    }.into_any(),
                    _ => view! { <div lang="ja" class="text-center mt-20 text-gray-400">"不明な画面です。"</div> }.into_any(),
                }}
            </main>
        </div>
    }
}
