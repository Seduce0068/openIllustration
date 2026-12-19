use crate::auth::api_fetch;
use crate::config::{
    API_BASE, CONTENT_INDEX_LOAD_ERROR, CONTENT_INDEX_NETWORK_ERROR, CONTENT_INDEX_UNAUTHORIZED,
    DASHBOARD_LOAD_FAILED_ANNOUNCEMENT, EventClosure, RETRY_LATER_MESSAGE,
};
use crate::content_viewer::ContentViewer;
use crate::export::ExportMyData;
use crate::models::ContentMeta;
use crate::query::{
    PendingFetch, SEARCH_DEBOUNCE_MS, append_query_param, build_content_query,
    content_empty_state_message, current_content_query, parse_content_query, search_filters_active,
    should_apply_response,
};
use crate::ui::{error_lang, retry_control};
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;

#[component]
pub(crate) fn Dashboard<R>(token: String, user_hash: String, on_report: R) -> impl IntoView
where
    R: Fn(String) + 'static + Clone + Send,
{
    let (items, set_items) = signal(Vec::<ContentMeta>::new());
    let (error, set_error) = signal(String::new());
    // URL は signal 定義位置で一度だけ同期読みする。Effect 内で set すると
    // 初期値の通知が fetch Effect を再加熱し、二重 GET になるため避ける。
    let initial_query = parse_content_query(&current_content_query());
    // 投票キューからのディープリンクで指定された CID。検索条件には使わず、
    // URL の正規化と該当カードの強調表示だけに使う。
    let (deep_link_cid, set_deep_link_cid) = signal(initial_query.cid);
    let (q, set_q) = signal(initial_query.q);
    let (tag, set_tag) = signal(initial_query.tag);
    let (content_type, set_content_type) = signal(initial_query.content_type);
    let (favorite_only, set_favorite_only) = signal(initial_query.favorite_only);
    // トグル成功後に一覧を再取得するためのトリガー。
    let (refresh_counter, set_refresh_counter) = signal(0u32);
    let on_favorite_changed = move || set_refresh_counter.update(|n| *n += 1);
    // Search ボタン（form submit）押下時の即時検索トリガー。
    // テキスト入力の 250ms デバウンスは維持したまま、明示操作だけ即時取得へ切り替える。
    let (search_submit, set_search_submit) = signal(0u32);

    let token_stored = StoredValue::new(token);
    // ContentViewer への受け渡しを廃止したため未使用。StoredValue 自体は残す方針のため保持する。
    let _user_hash_stored = StoredValue::new(user_hash);

    // レスポンスの世代カウンタ。入力変化ごとに進め、古い応答は捨てる。
    // Leptos の StoredValue は SyncStorage を要求するため、ここでは
    // wasm シングルスレッド前提の Rc を Effect クロージャで直接共有する。
    let generation = Rc::new(Cell::new(0u64));
    // 直近の「即時取得トリガー」の値。テキスト入力との切り分けに使う。
    // 第3要素は Search ボタンの submit カウンタ。
    let last_immediate = Rc::new(Cell::new((false, 0u32, 0u32)));
    // 実行中のデバウンスタイマー。
    let pending_fetch = Rc::new(RefCell::new(None::<PendingFetch>));
    // submit ハンドラから保留中タイマーを同期キャンセルするための参照。
    let search_pending = Rc::clone(&pending_fetch);
    // on_cleanup は Send+Sync を要求するため、Rc を含む PendingFetch ではなく
    // タイマーハンドル（i32）だけを StoredValue に持つ。
    let timer_handle = StoredValue::new(None::<i32>);

    // popstate（戻る／進む）では検索条件とディープリンク CID を batch で同時反映する。
    // batch にすることで fetch Effect は 1 回だけ再実行され、二重 GET にならない。
    // cid も同じ履歴条目に紐づくため、往復で古い強調表示が残らないように復元する。
    // refresh_counter / search_submit は操作トリガーなので URL から復元しない。
    let query_listener: StoredValue<Option<EventClosure>, LocalStorage> =
        StoredValue::new_local(None);
    let query_popstate: EventClosure = Closure::new(move |_: web_sys::Event| {
        let restored = parse_content_query(&current_content_query());
        batch(move || {
            set_q.set(restored.q);
            set_tag.set(restored.tag);
            set_content_type.set(restored.content_type);
            set_favorite_only.set(restored.favorite_only);
            set_deep_link_cid.set(restored.cid);
        });
    });
    if let Some(window) = web_sys::window() {
        let _ = window
            .add_event_listener_with_callback("popstate", query_popstate.as_ref().unchecked_ref());
        query_listener.set_value(Some(query_popstate));
    }
    on_cleanup(move || {
        let mut taken = None;
        query_listener.update_value(|slot| taken = slot.take());
        if let (Some(listener), Some(window)) = (taken, web_sys::window()) {
            let _ = window
                .remove_event_listener_with_callback("popstate", listener.as_ref().unchecked_ref());
        }
    });

    // 検索条件 -> URL。build_content_query の戻り値を pathname + query + hash へ
    // replaceState する（pushState は view のみ）。hash を残すのは view を壊さない
    // ため。比較は正規化後ではなく「生の location.search」と行う。正規化後と
    // 比べると未知キーやエンコード差で毎回差分が出て履歴を書き換え続ける。
    // replaceState は popstate を出さないため、書き換えてもこの Effect は再入しない。
    Effect::new(move |_| {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Ok(pathname) = window.location().pathname() else {
            return;
        };
        let Ok(hash) = window.location().hash() else {
            return;
        };
        let Ok(raw_search) = window.location().search() else {
            return;
        };
        let query = build_content_query(
            &q.get(),
            &tag.get(),
            &content_type.get(),
            favorite_only.get(),
        );
        // ディープリンクの cid を落とさずに正規化する（raw_search との比較もこの形で行う）。
        let query = append_query_param(&query, "cid", &deep_link_cid.get());
        if raw_search == query {
            return;
        }
        let url = format!("{pathname}{query}{hash}");
        if let Ok(history) = window.history() {
            let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&url));
        }
    });

    Effect::new(move |_| {
        let Some(window) = web_sys::window() else {
            return;
        };
        // 再実行前とアンマウント時にタイマーを止め、破棄済み Closure が
        // 呼ばれないようにする（Rc 側の Closure は再実行時に drop される）。
        on_cleanup(move || {
            if let Some(handle) = timer_handle.get_value()
                && let Some(window) = web_sys::window()
            {
                window.clear_timeout_with_handle(handle);
            }
        });
        let favorite = favorite_only.get();
        let refresh = refresh_counter.get();
        let submit = search_submit.get();
        let previous = last_immediate.get();
        // 採用した方式: q/tag/type のテキスト入力だけ 250ms デバウンスする。
        // favorite_only の変更・refresh_counter（お気に入りトグルの成功通知）・
        // search_submit（Search ボタン／Enter の submit）は即時取得する。
        // これらはユーザーの明示操作なので待たせず、
        // かつ連続テキスト入力による 1 文字ごとの GET を防ぐ。
        let immediate = favorite != previous.0 || refresh != previous.1 || submit != previous.2;
        last_immediate.set((favorite, refresh, submit));

        // テキスト signal もここで読み、入力変化を Effect の追跡対象にする。
        let query = build_content_query(&q.get(), &tag.get(), &content_type.get(), favorite);
        let token = token_stored.get_value();

        let generation_cell = Rc::clone(&generation);
        let response_generation = generation_cell.get() + 1;
        generation_cell.set(response_generation);

        // 前回の予約をキャンセル（デバウンス）。Closure も drop して
        // キャンセル済みタイマーの Rust 側データが残らないようにする。
        let pending = Rc::clone(&pending_fetch);
        if let Some(old) = pending.borrow_mut().take() {
            if let Some(handle) = old.handle {
                window.clear_timeout_with_handle(handle);
            }
            drop(old.closure);
        }

        let fetch = move || {
            let query = query.clone();
            let token = token.clone();
            let generation_cell = Rc::clone(&generation_cell);
            spawn_local(async move {
                match api_fetch(
                    |jwt| {
                        // 共有 signal 未登録時は従来どおり prop のトークンを使う。
                        let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                        Request::get(&format!("{}/content{}", API_BASE, query))
                            .header("Authorization", &format!("Bearer {}", jwt))
                    },
                    true,
                )
                .await
                {
                    Ok(res) if res.ok() => match res.json::<Vec<ContentMeta>>().await {
                        Ok(list) => {
                            if should_apply_response(generation_cell.get(), response_generation) {
                                set_error.set(String::new());
                                set_items.set(list);
                            }
                        }
                        // HTTP 成功でも JSON 解析失敗なら無音にせず固定文言を出す。
                        Err(_) => {
                            if should_apply_response(generation_cell.get(), response_generation) {
                                set_error.set(CONTENT_INDEX_LOAD_ERROR.to_string());
                            }
                        }
                    },
                    // 401 だけは再ログイン案内へ切り替える。500 等は従来の LOAD_ERROR を維持する。
                    Ok(res) if res.status() == 401 => {
                        if should_apply_response(generation_cell.get(), response_generation) {
                            set_error.set(CONTENT_INDEX_UNAUTHORIZED.to_string());
                        }
                    }
                    // 429 はレート制限専用文言へ切り替え、共通の再読み込み導線を出す。
                    Ok(res) if res.status() == 429 => {
                        if should_apply_response(generation_cell.get(), response_generation) {
                            set_error.set(RETRY_LATER_MESSAGE.to_string());
                        }
                    }
                    Ok(_) => {
                        if should_apply_response(generation_cell.get(), response_generation) {
                            set_error.set(CONTENT_INDEX_LOAD_ERROR.to_string());
                        }
                    }
                    Err(_) => {
                        if should_apply_response(generation_cell.get(), response_generation) {
                            set_error.set(CONTENT_INDEX_NETWORK_ERROR.to_string());
                        }
                    }
                }
            });
        };

        let closure: Closure<dyn FnMut()> = Closure::new(fetch);
        let delay = if immediate { 0 } else { SEARCH_DEBOUNCE_MS };
        let handle = window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                closure.as_ref().unchecked_ref(),
                delay,
            )
            .ok();
        timer_handle.set_value(handle);
        *pending.borrow_mut() = Some(PendingFetch { handle, closure });
    });

    view! {
        <div class="mt-8">
            <section data-testid="export-section" class="border border-white/10 p-4 mb-8 flex flex-wrap items-center justify-between gap-4">
                <div>
                    <h2 lang="en" class="text-xs font-bold tracking-widest uppercase">"MY DATA"</h2>
                    <p lang="en" class="text-[9px] text-gray-500 mt-1">
                        "DOWNLOAD ALL OF YOUR DATA AS JSON."
                    </p>
                </div>
                <ExportMyData token=token_stored.get_value() />
            </section>
            <search>
                <form
                    on:submit=move |ev| {
                        ev.prevent_default();
                        // 保留中のデバウンスタイマーを同期キャンセルし、重複 GET を防ぐ。
                        let old = search_pending.borrow_mut().take();
                        if let Some(old) = old {
                            if let Some(handle) = old.handle
                                && let Some(window) = web_sys::window()
                            {
                                window.clear_timeout_with_handle(handle);
                            }
                            drop(old.closure);
                        }
                        // Effect を再実行させ、現在の条件で delay=0 の即時検索を予約する。
                        set_search_submit.update(|n| *n += 1);
                    }
                    class="grid grid-cols-1 md:grid-cols-[1fr_1fr_auto_auto_auto] gap-4 items-end border border-white/10 p-4"
                >
                    <div class="space-y-1">
                        <label for="content-q" lang="en" class="block text-[9px] uppercase tracking-widest text-gray-500">
                            "Search"
                        </label>
                        <input
                            id="content-q"
                            name="q"
                            type="search"
                            lang="en"
                            autocomplete="off"
                            autocapitalize="none"
                            spellcheck="false"
                            placeholder="TITLE OR DESCRIPTION"
                            on:input=move |ev| set_q.set(event_target_value(&ev))
                            prop:value=q
                            class="w-full bg-black border border-white/20 p-3 text-xs"
                        />
                    </div>
                    <div class="space-y-1">
                        <label for="content-tag" lang="en" class="block text-[9px] uppercase tracking-widest text-gray-500">
                            "Tag"
                        </label>
                        <input
                            id="content-tag"
                            name="tag"
                            type="search"
                            lang="en"
                            autocomplete="off"
                            autocapitalize="none"
                            spellcheck="false"
                            placeholder="TAG"
                            on:input=move |ev| set_tag.set(event_target_value(&ev))
                            prop:value=tag
                            class="w-full bg-black border border-white/20 p-3 text-xs"
                        />
                    </div>
                    <div class="space-y-1">
                        <label for="content-type" lang="en" class="block text-[9px] uppercase tracking-widest text-gray-500">
                            "Type"
                        </label>
                        <select
                            id="content-type"
                            name="type"
                            lang="en"
                            on:change=move |ev| set_content_type.set(event_target_value(&ev))
                            prop:value=content_type
                            class="w-full bg-black border border-white/20 p-3 text-xs"
                        >
                            <option value="" lang="en">"ALL"</option>
                            <option value="Illustration" lang="en">"Illustration"</option>
                            <option value="Novel" lang="en">"Novel"</option>
                        </select>
                    </div>
                    <div class="flex items-center gap-2 pb-3">
                        <input
                            id="favorite-only"
                            name="favorite_only"
                            type="checkbox"
                            on:change=move |ev: web_sys::Event| {
                                set_favorite_only.set(event_target_checked(&ev))
                            }
                            prop:checked=favorite_only
                            class="h-4 w-4 accent-green-500 cursor-pointer"
                        />
                        <label for="favorite-only" lang="en"
                            class="text-[9px] uppercase tracking-widest text-gray-500 cursor-pointer">
                            "Favorites only"
                        </label>
                    </div>
                    <button type="submit" lang="en"
                        class="py-3 px-6 border border-white/20 text-[10px] uppercase tracking-widest hover:bg-white/10 transition-colors">
                        "Search"
                    </button>
                </form>
            </search>
            // エラー時は前回成功時の件数を読み上げない（古い件数が残るため）。
            // 成功時は従来どおり件数を告知し、失敗時は取得失敗を dedicated に告知する。
            <p role="status" aria-live="polite" lang=move || error_lang(if error.get().is_empty() { "件のコンテンツを表示中" } else { DASHBOARD_LOAD_FAILED_ANNOUNCEMENT }) class="sr-only">
                {move || if error.get().is_empty() {
                    format!("{}件のコンテンツを表示中", items.get().len())
                } else {
                    DASHBOARD_LOAD_FAILED_ANNOUNCEMENT.to_string()
                }}
            </p>
            // 一覧取得の失敗は items が前回成功値を保持していても常に表示する。
            // （空状態の中に出すと items が残っているときにエラーが消えていた。）
            <Show when=move || !error.get().is_empty() fallback=|| ()>
                <p role="alert" data-testid="dashboard-error" lang=move || error_lang(&error.get()) class="text-xs text-red-500 mb-4">
                    {move || error.get()}
                </p>
                {move || retry_control("dashboard", {
                    let set_submit = set_search_submit;
                    move || set_submit.update(|n| *n += 1)
                })}
            </Show>
            // 401 のときだけ、既存の LOG OUT ボタンからの再ログインを案内する。
            <Show when=move || error.get() == CONTENT_INDEX_UNAUTHORIZED fallback=|| ()>
                <p data-testid="dashboard-relogin-hint" role="status" aria-live="polite"
                    lang="ja" class="text-xs text-gray-400 mb-4">
                    "LOG OUT からログアウトし、再度 JPKI でログインしてください。"
                </p>
            </Show>
            <div class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-8 mt-8">
                <For
                    each=move || items.get()
                    key=|item| item.cid.clone()
                    children=move |item| {
                        view! {
                            <ContentViewer
                                cid=item.cid.clone()
                                expected_checksum=item.checksum.clone()
                                content_type=item.content_type.clone()
                                price=item.price
                                token=token_stored.get_value()
                                title=item.title.clone()
                                description=item.description.clone()
                                tags=item.tags.clone()
                                is_favorite=item.is_favorite
                                on_favorite_changed=on_favorite_changed
                                on_report=on_report.clone()
                                highlighted=deep_link_cid.get() == item.cid
                            />
                        }
                    }
                />
                <Show when=move || items.get().is_empty() fallback=|| ()>
                    <div class="border border-white/10 p-4 flex flex-col items-center justify-center text-[10px] text-gray-400 col-span-full gap-2">
                        <span class="italic opacity-50">
                            {move || content_empty_state_message(&q.get(), &tag.get(), &content_type.get(), favorite_only.get())}
                        </span>
                        <Show when=move || search_filters_active(&q.get(), &tag.get(), &content_type.get(), favorite_only.get()) fallback=|| ()>
                            <button
                                type="button"
                                data-testid="clear-search-filters"
                                on:click=move |_| {
                                    set_q.set(String::new());
                                    set_tag.set(String::new());
                                    set_content_type.set(String::new());
                                    set_favorite_only.set(false);
                                    // ディープリンク CID も検索条件の一部。残すと URL 正規化 Effect が
                                    // cid を復元し、該当カードの強調表示が消えないため同時にクリアする。
                                    set_deep_link_cid.set(String::new());
                                    // ADR-0013 P4: 条件を消すとボタン自体が DOM から消えるため、
                                    // フォーカスを検索フォーム先頭へ移して操作位置を保持する。
                                    if let Some(input) = web_sys::window()
                                        .and_then(|window| window.document())
                                        .and_then(|doc| doc.get_element_by_id("content-q"))
                                        .and_then(|input| input.dyn_into::<web_sys::HtmlInputElement>().ok())
                                    {
                                        let _ = input.focus();
                                    }
                                }
                                class="border border-white/20 px-3 py-1 text-gray-400 hover:bg-white/10 hover:text-white transition-colors">
                                "条件をクリア"
                            </button>
                        </Show>
                    </div>
                </Show>
            </div>
        </div>
    }
}
