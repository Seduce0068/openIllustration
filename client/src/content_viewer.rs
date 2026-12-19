use crate::auth::api_fetch;
use crate::config::{API_BASE, RETRY_LATER_MESSAGE, format_local_datetime};
use crate::jxl;
use crate::markdown::{
    cid_scope_token, forensic_panel_id, illustration_aria_label, render_content_meta_html,
    render_markdown_scoped, render_toc_with_prefix,
};
use crate::models::AuditLog;
use crate::query::url_encode;
use crate::ui::{datetime_content, error_lang, retry_control};
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

/// 公開集計の鮮度警告文言。error_lang 判定と DOM 描画の双方で同じ値を参照する。
pub(crate) const PUBLIC_STATS_STALE_MESSAGE: &str =
    "公開集計の生成から一定時間が経過しています。更新して最新の状態を確認してください。";

/// 本文取得が 401 のときに LOG OUT からの再ログインを案内する dedicated 文言。
pub(crate) const CONTENT_RELOGIN_HINT: &str =
    "LOG OUT からログアウトし、再度 JPKI でログインしてください。";

/// コンテンツ本文の取得失敗時に表示する固定文言を HTTP ステータスから選ぶ。
/// `None` はバイナリ読取失敗や通信エラー（ステータスが無い）を表す。
/// レスポンス本文や生エラーは機微情報を含み得るため一切渡さない。
pub(crate) fn content_load_error_message(status: Option<u16>) -> String {
    match status {
        Some(code) => format!("コンテンツの取得に失敗しました (HTTP {code})."),
        None => "コンテンツの取得に失敗しました。".to_string(),
    }
}

/// 検証状態からバッジ文言を決める（表示ロジックをテスト可能にするため分離）。
/// チェックサム不一致・JXL デコード失敗・取得失敗は「改ざん検知」とは別の状態として扱う。
pub(crate) fn verification_badge_text(
    verified: Option<bool>,
    decode_failed: bool,
    load_failed: bool,
) -> &'static str {
    if load_failed {
        return "× LOAD FAILED";
    }
    match (verified, decode_failed) {
        (Some(true), _) => "● VERIFIED",
        (Some(false), true) => "× DECODE FAILED",
        (Some(false), false) => "× COMPROMISED",
        (None, _) => "○ PENDING",
    }
}

/// お気に入り更新の失敗文言を状態から決める純粋ヘルパー。
/// 401 だけ再ログインを案内し、それ以外は従来の文言を維持する。
/// `None` は通信エラー（HTTP ステータスが無い）を表す。
pub(crate) fn favorite_error_message(status: Option<u16>) -> String {
    match status {
        Some(401) => "再ログインが必要です。".to_string(),
        Some(status) => format!("Failed to update favorite (HTTP {status})."),
        None => "Network error updating favorite.".to_string(),
    }
}

#[component]
pub(crate) fn ContentViewer<F, R>(
    cid: String,
    expected_checksum: String,
    content_type: String,
    price: i64,
    token: String,
    title: String,
    description: String,
    tags: Vec<String>,
    is_favorite: bool,
    on_favorite_changed: F,
    on_report: R,
    highlighted: bool,
) -> impl IntoView
where
    F: Fn() + 'static + Clone,
    R: Fn(String) + 'static + Clone,
{
    let cid_label = cid.clone();
    let data_cid = cid.clone();
    let report_click_cid = cid.clone();
    let report_click = on_report;
    // 一覧の複数カードが同じ markdown を描画しても DOM id / TOC アンカーが衝突しないよう、
    // cid 由来の属性安全なトークンを名前空間として使う。
    let cid_token = cid_scope_token(&cid);
    let heading_prefix = cid_token.clone();
    // メタデータは信頼できない入力なので、escape_html_text を通した文字列だけを
    // inner_html へ渡す（Markdown 本文/TOC の既存レンダリングには触れない）。
    let meta_html = render_content_meta_html(&title, &description, &tags);
    // canvas の読み上げラベル。無題なら cid 先頭 8 文字を添える。
    // entry_hash や検証バッジの契約には触れない。
    let canvas_aria_label = illustration_aria_label(&title, &cid);
    let (verified, set_verified) = signal(None::<bool>);
    // チェックサムは正常だが JXL のデコードに失敗した場合を改ざん検知と区別する。
    let (decode_error, set_decode_error) = signal(false);
    // 小説本文が UTF-8 として読めない場合もデコード失敗として扱い、JXL と同じ
    // バッジ契約（× DECODE FAILED）を維持する。entry_hash と正規経路は不変。
    let (novel_decode_error, set_novel_decode_error) = signal(false);
    // HTTP エラー／バイナリ読取失敗は改ざん検知ではなく取得失敗として扱う。
    let (content_load_error, set_content_load_error) = signal(String::new());
    // ADR-0013 P4: 本文取得失敗からの復帰用トリガ。
    let (content_reload, set_content_reload) = signal(0u64);
    // 401 のときだけ dedicated な再ログイン案内を出す（本文はエコーしない）。
    let (content_unauthorized, set_content_unauthorized) = signal(false);
    let (novel_html, set_novel_html) = signal(String::new());
    let (novel_toc, set_novel_toc) = signal(String::new());
    let (audit_logs, set_audit_logs) = signal(Vec::<AuditLog>::new());
    let (audit_error, set_audit_error) = signal(String::new());
    let (show_audit, set_show_audit) = signal(false);
    // 監査ログの「再読み込み」押下で Effect を再加熱するためのトリガ。
    let (audit_reload, set_audit_reload) = signal(0u32);
    let canvas_ref = NodeRef::<leptos::html::Canvas>::new();
    // 監査パネルのフォーカス管理用。CLOSE / Escape でトグルへ戻す。
    let audit_toggle_ref = NodeRef::<leptos::html::Button>::new();
    // パネル展開時の初期フォーカス先（FORENSIC_TIMELINE 見出し）。
    let audit_heading_ref = NodeRef::<leptos::html::H3>::new();
    // CLOSE は Tab 到達可能な通常ボタンとして残す（初期フォーカス先ではない）。
    let audit_close_ref = NodeRef::<leptos::html::Button>::new();

    // Show が true になった後に見出しへフォーカスを移す。
    // <Show> が DOM を挿入するのを待つため requestAnimationFrame で 1 フレーム遅らせる。
    Effect::new(move |_| {
        if !show_audit.get() {
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        let heading_ref = audit_heading_ref;
        let focus_heading = Closure::once_into_js(move |_: f64| {
            if let Some(heading) = heading_ref.get() {
                let _ = heading.focus();
            }
        });
        let _ = window.request_animation_frame(focus_heading.unchecked_ref());
    });

    let token_stored = StoredValue::new(token);
    // For は同じ cid の行を作り直さないため、トグル状態はカード内で保持し、
    // 成功時に親へ通知して一覧を再取得する。
    let (favorite, set_favorite) = signal(is_favorite);
    let (favorite_error, set_favorite_error) = signal(String::new());
    // 送信中の二重クリックを防ぐガード。成功・失敗いずれでも必ず解除する。
    let (favorite_busy, set_favorite_busy) = signal(false);

    let favorite_cid = cid.clone();
    let toggle_favorite = move |_| {
        // 新しい試行では前回のエラーを消す（do_vote と同一方針）。
        set_favorite_error.set(String::new());
        // 同期ガード。DOM の disabled 反映より前に届く2回目のクリックもここで止める。
        if favorite_busy.get() {
            return;
        }
        set_favorite_busy.set(true);
        let cid = favorite_cid.clone();
        let token = token_stored.get_value();
        let turning_on = !favorite.get();
        let on_favorite_changed = on_favorite_changed.clone();
        spawn_local(async move {
            let url = format!("{}/content/{}/favorite", API_BASE, url_encode(&cid));
            let res = api_fetch(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    let builder = if turning_on {
                        Request::post(&url)
                    } else {
                        Request::delete(&url)
                    };
                    builder.header("Authorization", &format!("Bearer {}", jwt))
                },
                true,
            )
            .await;

            match res {
                Ok(response) if response.ok() => {
                    set_favorite_error.set(String::new());
                    set_favorite.set(turning_on);
                    // 一覧を再取得して、サーバー側の状態と表示を揃える。
                    on_favorite_changed();
                }
                Ok(response) => {
                    set_favorite_error.set(favorite_error_message(Some(response.status())));
                }
                Err(_) => {
                    set_favorite_error.set(favorite_error_message(None));
                }
            }
            // 成否にかかわらずガードを解除し、次のトグルを受け付けられるようにする。
            set_favorite_busy.set(false);
        });
    };

    // 監査ログは本文取得とは独立に、パネルを開くたびに取得する。
    // 取得済みフラグは in-flight の二重取得を防ぐためだけに使い、
    // 失敗時だけでなく close_audit でも戻す（再オープン時に必ず最新を再取得）。
    let audit_cid = cid.clone();
    let audit_fetched_cid: StoredValue<Option<String>> = StoredValue::new(None);
    Effect::new(move |_| {
        // 再読み込みボタンの押下を追跡対象にする（取得成功時は履歴を残さない）。
        let _ = audit_reload.get();
        if !show_audit.get() {
            return;
        }
        let cid = audit_cid.clone();
        let fetched = audit_fetched_cid.get_value();
        if fetched.as_deref() == Some(cid.as_str()) {
            return;
        }
        // 取得開始時にフラグを立て、完了待ちの間の再トグルでも二重取得しないようにする。
        audit_fetched_cid.set_value(Some(cid.clone()));
        let token = token_stored.get_value();
        spawn_local(async move {
            match api_fetch(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::get(&format!("{}/content/{}/audit", API_BASE, url_encode(&cid)))
                        .header("Authorization", &format!("Bearer {}", jwt))
                },
                true,
            )
            .await
            {
                Ok(response) if response.ok() => match response.json::<Vec<AuditLog>>().await {
                    Ok(logs) => {
                        set_audit_error.set(String::new());
                        set_audit_logs.set(logs);
                    }
                    Err(_) => {
                        // 解析失敗は再試行対象。フラグを戻して再オープン時に再取得できるようにする。
                        audit_fetched_cid.set_value(None);
                        set_audit_error.set("監査ログの解析に失敗しました。".to_string());
                    }
                },
                Ok(response) => {
                    // HTTP エラーも再試行対象。フラグを戻す。
                    audit_fetched_cid.set_value(None);
                    let status = response.status();
                    set_audit_error.set(if status == 429 {
                        RETRY_LATER_MESSAGE.to_string()
                    } else {
                        format!("監査ログの取得に失敗しました (HTTP {status}).")
                    });
                }
                Err(_) => {
                    // ネットワークエラーも再試行対象。フラグを戻す。
                    audit_fetched_cid.set_value(None);
                    set_audit_error.set("Network error loading audit log.".to_string());
                }
            }
        });
    });

    let ct_ef = content_type.clone();
    Effect::new(move |_| {
        // reload カウンタの変化でこの Effect を再加熱する。
        let _reload_generation = content_reload.get();
        let cid = cid.clone();
        let heading_prefix = heading_prefix.clone();
        let expected_checksum = expected_checksum.clone();
        let ct = ct_ef.clone();
        let token = token_stored.get_value();
        spawn_local(async move {
            // 再取得や cid 切り替えで前回の失敗表示が残らないようにする。
            set_decode_error.set(false);
            set_novel_decode_error.set(false);
            set_content_load_error.set(String::new());
            set_content_unauthorized.set(false);
            // 前回の VERIFIED が新レスポンス到着まで残ると古い検証結果を事実として
            // 提示してしまう。再取得中は PENDING（None）へ戻す。
            set_verified.set(None);
            let url = format!("{}/content/{}", API_BASE, url_encode(&cid));
            let res = api_fetch(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::get(&url).header("Authorization", &format!("Bearer {}", jwt))
                },
                true,
            )
            .await;

            match res {
                Ok(response) if response.ok() => match response.binary().await {
                    Ok(bytes) => {
                        let is_ok = common::verify_checksum(&bytes, &expected_checksum);
                        // チェックサム検証時点の値を入れ、Illustration ではデコード結果で上書きする。
                        set_verified.set(Some(is_ok));

                        if is_ok && !bytes.is_empty() {
                            if ct == "Illustration" {
                                if let Some(canvas) = canvas_ref.get() {
                                    use wasm_bindgen::JsCast;
                                    let el: web_sys::HtmlCanvasElement =
                                        (*canvas).clone().unchecked_into();
                                    match jxl::decode_jxl_to_canvas(&bytes, el) {
                                        Ok(()) => set_verified.set(Some(true)),
                                        Err(_) => {
                                            // デコーダのエラー値には内部情報が含まれ得るため表示せず、
                                            // 固定文言の専用エラーに切り替える。
                                            set_decode_error.set(true);
                                            set_verified.set(Some(false));
                                        }
                                    }
                                } else {
                                    // キャンバスが未取得では描画できず、成功として扱えない。
                                    set_decode_error.set(true);
                                    set_verified.set(Some(false));
                                }
                            } else {
                                // 不正 UTF-8 を lossy に置換して成功扱いにせず、JXL デコード失敗と
                                // 同じ dedicated エラー representation へ切り替える。
                                match String::from_utf8(bytes) {
                                    Ok(text) => {
                                        // 本文と TOC は同じテキスト・同じ cid 由来 prefix から生成し、
                                        // カード間でアンカーが衝突しないようにする。
                                        set_novel_toc
                                            .set(render_toc_with_prefix(&text, &heading_prefix));
                                        set_novel_html
                                            .set(render_markdown_scoped(&text, &heading_prefix));
                                    }
                                    Err(_) => {
                                        // 生バイトやデコーダの詳細は出さず固定文言のみを表示する。
                                        set_novel_decode_error.set(true);
                                        set_verified.set(Some(false));
                                    }
                                }
                            }
                        } else if is_ok && ct == "Illustration" {
                            // チェックサムが一致しても空バイトでは JXL をデコードできない。
                            set_decode_error.set(true);
                            set_verified.set(Some(false));
                        } else if is_ok {
                            // 空バイトの Novel も本文なしを正常と誤認させない。
                            // Illustration と同じく dedicated デコード失敗へ落とす。
                            set_novel_decode_error.set(true);
                            set_verified.set(Some(false));
                        }
                    }
                    // バイナリ読取失敗は改ざんではなく取得失敗として固定文言を出す。
                    Err(_) => {
                        set_verified.set(Some(false));
                        set_content_load_error.set(content_load_error_message(None));
                    }
                },
                // HTTP エラー本文は見ず、ステータス番号だけを固定文言へ埋め込む。
                Ok(response) => {
                    set_verified.set(Some(false));
                    let status = response.status();
                    set_content_unauthorized.set(status == 401);
                    set_content_load_error.set(content_load_error_message(Some(status)));
                }
                Err(_) => {
                    set_verified.set(Some(false));
                    set_content_load_error.set(content_load_error_message(None));
                }
            }
        });
    });

    let ct_can = content_type.clone();
    let ct_nov = content_type.clone();
    let ct_bad = content_type.clone();
    let ct_toc = content_type.clone();
    // 動的属性のクロージャが値を move しないよう StoredValue で保持する。
    // トグルの aria-controls とパネルの id は同じ一意値を指す。
    let audit_panel_id: StoredValue<String> = StoredValue::new(forensic_panel_id(&cid_token));
    let audit_controls_id: StoredValue<String> =
        StoredValue::new(audit_panel_id.get_value().clone());

    // パネルを閉じたら取得済みフラグを戻す。次回オープンで必ず再取得し、
    // 監査ログ追加後の再オープンでも最新のタイムラインを表示する。
    let close_audit = move || {
        if show_audit.get_untracked() {
            set_show_audit.set(false);
            audit_fetched_cid.set_value(None);
            if let Some(toggle) = audit_toggle_ref.get() {
                let _ = toggle.focus();
            }
        }
    };

    view! {
        <div data-testid="content-card"
            data-cid=move || data_cid.clone()
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                // ダイアログ内（トグル含む）で Escape が押されたら閉じてフォーカスを戻す。
                if ev.key() == "Escape" && show_audit.get() {
                    close_audit();
                }
                // non-modal パネルのため Tab / Shift+Tab は prevent_default しない。
                // Escape / CLOSE で閉じる契約は維持しつつ、キーボードフォーカスは
                // パネル外の背景（ナビ・他カード等）へ自然に移動できるようにする。
            }
            class=move || format!("p-4 border border-white/10 bg-black text-white space-y-4 flex flex-col h-full {}", if highlighted { "ring-1 ring-green-500" } else { "" })>
            <div class="flex justify-between items-start">
                <p class="text-[8px] text-gray-400 truncate flex-1 mr-2">{cid_label.clone()}</p>
                <div class="flex gap-2">
                    <button
                        type="button"
                        on:click=toggle_favorite
                        data-testid="favorite-toggle"
                        disabled=move || favorite_busy.get()
                        lang="en"
                        aria-label="Favorites"
                        aria-pressed=move || if favorite.get() { "true" } else { "false" }
                        class="min-h-6 min-w-6 text-[10px] border border-white/20 px-1 hover:bg-white/10 transition-colors disabled:opacity-50">
                        {move || if favorite.get() { "★" } else { "☆" }}
                    </button>
                    <button lang="en" on:click=move |_| {
                            if show_audit.get_untracked() {
                                close_audit();
                            } else {
                                set_show_audit.set(true);
                            }
                        }
                        node_ref=audit_toggle_ref
                        aria-expanded=move || if show_audit.get() { "true" } else { "false" }
                        aria-controls=move || audit_controls_id.get_value().to_string()
                        class="min-h-6 min-w-6 text-[8px] border border-white/20 px-1 hover:bg-white/10 transition-colors uppercase">
                        "Audit"
                    </button>
                    <button
                        type="button"
                        lang="en"
                        on:click=move |_| report_click(report_click_cid.clone())
                        data-testid="content-report-button"
                        class="min-h-6 min-w-6 text-[8px] border border-white/20 px-1 hover:bg-white/10 transition-colors uppercase">
                        "Report"
                    </button>
                </div>
            </div>
            <Show when=move || !favorite_error.get().is_empty() fallback=|| ()>
                <p role="alert" data-testid="favorite-error" lang=move || error_lang(&favorite_error.get()) class="text-[8px] text-red-500">{move || favorite_error.get()}</p>
            </Show>
            <div class="border-b border-white/10 pb-3" inner_html=meta_html />

            <Show when=move || verified.get() == Some(true) && ct_toc == "Novel" && !novel_toc.get().is_empty() fallback=|| ()>
                <details class="border border-white/10 bg-white/5 p-3">
                    <summary lang="en" class="text-[10px] tracking-widest uppercase text-gray-400 hover:text-white cursor-pointer">
                        "Table of Contents"
                    </summary>
                    <nav aria-label="目次" lang="ja" class="mt-3 space-y-1 max-h-40 overflow-y-auto" inner_html=move || novel_toc.get() />
                </details>
            </Show>

            <div class="aspect-square bg-white/5 flex items-center justify-center relative overflow-hidden group">
                <canvas node_ref=canvas_ref
                    role="img"
                    aria-label=move || {
                        // 失敗状態では有効な画像であるかのようなラベルを出さない（a11y）。
                        let base = canvas_aria_label.clone();
                        if !content_load_error.get().is_empty() {
                            format!("画像を表示できません。{base}")
                        } else if decode_error.get() || novel_decode_error.get() {
                            format!("画像をデコードできません。{base}")
                        } else {
                            base
                        }
                    }
                    class=move || format!("max-w-full max-h-full object-contain {}", if verified.get() == Some(true) && ct_can == "Illustration" { "" } else { "hidden" }) />

                <Show when=move || verified.get() == Some(true) && ct_nov == "Novel" fallback=|| ()>
                    <div class="p-4 text-xs prose prose-invert max-w-none w-full overflow-y-auto h-full" inner_html=move || novel_html.get() />
                </Show>

                {move || match verified.get() {
                    Some(true) => view! {
                        // 支援は無効（Settlement Pending）のためタブ停止点を作らない。
                        // aria-disabled と説明テキストで状態を伝え、lang を明示する。
                        <div data-testid="support-overlay" lang="en" aria-disabled="true"
                            class="absolute inset-0 bg-black/60 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 [@media(hover:none)]:opacity-100 transition-opacity flex flex-col items-center justify-center p-6 text-center space-y-4">
                            <p lang="en" class="text-[10px] font-bold tracking-widest text-white uppercase">"Support Creator"</p>
                            <p lang="en" class="text-[20px] font-bold text-green-500 font-mono">{price} " JPYC"</p>
                            <button disabled lang="en"
                                class="px-6 py-2 border border-white/20 text-gray-500 cursor-not-allowed font-bold text-[10px] uppercase">
                                "Settlement Pending"
                            </button>
                            <p data-testid="support-disabled-note" lang="en" class="text-[8px] text-gray-400 italic">"JPYC settlement verification is in development. Support is disabled until then."</p>
                        </div>
                    }.into_any(),
                    Some(false) => view! {
                        <div class="text-center p-4" data-testid="content-verification-error">
                            <Show when=move || !content_load_error.get().is_empty() fallback=|| ()>
                                <p role="alert" lang=move || error_lang("Content Load Failed") data-testid="content-load-error" class="text-red-500 font-bold text-[10px] mb-2 uppercase">
                                    "Content Load Failed"
                                </p>
                                <p data-testid="content-load-error-detail" lang=move || error_lang(&content_load_error.get()) class="text-gray-500 text-[8px]">
                                    {move || content_load_error.get()}
                                </p>
                                <Show when=move || content_unauthorized.get() fallback=|| ()>
                                    <p data-testid="content-relogin-hint" role="status" aria-live="polite"
                                        lang=move || error_lang(CONTENT_RELOGIN_HINT) class="text-xs text-gray-400 mb-2">
                                        {CONTENT_RELOGIN_HINT}
                                    </p>
                                </Show>
                                {move || retry_control("content", {
                                    let set_reload = set_content_reload;
                                    move || set_reload.update(|n| *n += 1)
                                })}
                            </Show>
                            <Show when=move || content_load_error.get().is_empty() && decode_error.get() fallback=|| ()>
                                <p role="alert" lang=move || error_lang("JXL Decode Failed") data-testid="jxl-decode-error" class="text-red-500 font-bold text-[10px] mb-2 uppercase">
                                    "JXL Decode Failed"
                                </p>
                                <p data-testid="jxl-decode-error-detail" lang="ja" class="text-gray-500 text-[8px]">
                                    "JXL のデコードに失敗しました。"
                                </p>
                            </Show>
                            // 小説本文の UTF-8 失敗は JXL とは別の dedicated role=alert で告知する。
                            <Show when=move || content_load_error.get().is_empty() && novel_decode_error.get() fallback=|| ()>
                                <p role="alert" lang=move || error_lang("Novel Decode Failed") data-testid="novel-decode-error" class="text-red-500 font-bold text-[10px] mb-2 uppercase">
                                    "Novel Decode Failed"
                                </p>
                                <p data-testid="novel-decode-error-detail" lang="ja" class="text-gray-500 text-[8px]">
                                    "小説本文の UTF-8 デコードに失敗しました。"
                                </p>
                            </Show>
                            <Show when=move || content_load_error.get().is_empty() && !decode_error.get() && !novel_decode_error.get() fallback=|| ()>
                                <p role="alert" data-testid="integrity-breach" lang="en" class="text-red-500 font-bold text-[10px] mb-2 uppercase">"Integrity Breach Detected"</p>
                                <p lang="en" class="text-gray-500 text-[8px]">"Wasm checksum does not match forensic registry."</p>
                            </Show>
                        </div>
                    }.into_any(),
                    None => view! { <span role="status" aria-live="polite" lang="en" class="text-[10px] text-gray-400 animate-pulse motion-reduce:animate-none uppercase tracking-tighter">"Verifying_Integrity..."</span> }.into_any(),
                }}

                // このパネルは画像エリアに重なる non-modal disclosure（non-modal dialog）であり、
                // モーダルではない。背景（nav・他カード・Audit/favorite トグル）は引き続き
                // 操作可能なままなので、背景を aria-hidden / inert にしない。
                <Show when=move || show_audit.get() fallback=|| ()>
                    <div id=move || audit_panel_id.get_value().to_string()
                        role="dialog"
                        aria-label="Forensic Timeline"
                        class="absolute inset-0 bg-black/95 z-20 p-4 overflow-y-auto border border-white/20">
                        // パネル展開時の初期フォーカス先。tabindex=-1 で Tab 停止点は増やさない。
                        <h3 lang="en" tabindex="-1" data-testid="audit-timeline-heading"
                            node_ref=audit_heading_ref
                            class="text-[10px] font-bold mb-4 border-b border-white/10 pb-2">"FORENSIC_TIMELINE"</h3>
                        <Show when=move || !audit_error.get().is_empty() fallback=|| ()>
                            <p role="alert" data-testid="audit-error" lang=move || error_lang(&audit_error.get()) class="text-[8px] text-red-500">
                                {move || audit_error.get()}
                            </p>
                            {move || retry_control("audit", {
                                let fetched = audit_fetched_cid;
                                let set_reload = set_audit_reload;
                                move || {
                                    fetched.set_value(None);
                                    set_reload.update(|n| *n += 1);
                                }
                            })}
                        </Show>
                        <div class="space-y-4">
                            <For
                                each=move || audit_logs.get()
                                key=|log| log.log_id
                                children=move |log| {
                                    // 表示は整形済み日時、生 ISO は title 属性へ保持する。
                                    let created_at = log.created_at.clone();
                                    let created_display = format_local_datetime(&log.created_at);
                                    let created_lang = error_lang(&created_display);
                                    // ユーザー由来の自由入力（監査理由）は言語を確定できないため、
                                    // error_lang を適用せず lang 属性を付けない（固定文言のみが判定対象）。
                                    let reason = log.reason.clone().unwrap_or_default();
                                    view! {
                                        <div class="text-[8px] space-y-1">
                                            <div class="flex justify-between text-gray-400">
                                                <span data-testid="audit-created-at" title=created_at lang=created_lang>{datetime_content(created_display)}</span>
                                                <span lang="en" class="text-green-500">{log.new_status.clone()}</span>
                                            </div>
                                            <p lang="en" class="text-gray-300">"By: " {log.changed_by.clone()}</p>
                                            <p class="italic"><span lang="en">"Reason: "</span><span>{reason}</span></p>
                                            <p lang="ja" class="text-[8px] text-gray-500">"※ 表示は要約です。全文は運用者へお問い合わせください"</p>
                                            <p lang="en" class="text-[10px] text-gray-400 break-all font-mono">"Hash: " {log.entry_hash.clone()}</p>
                                        </div>
                                    }
                                }
                            />
                        </div>
                        <button on:click=move |_| {
                                // ダイアログを閉じた後、フォーカスをトグルへ戻し、
                                // 取得済みフラグを戻して次回オープンで再取得する。
                                close_audit();
                            }
                            lang="en"
                            node_ref=audit_close_ref
                            class="mt-4 w-full py-2 border border-white/20 text-[8px] hover:bg-white/10">
                            "CLOSE"
                        </button>
                    </div>
                </Show>
            </div>
            <div class="text-[10px] tracking-widest font-bold mt-auto flex justify-between items-center">
                <div class="flex items-center gap-4">
                    <span data-testid="content-verification-badge" role="status" aria-live="polite" lang="en" class=move || match verified.get() {
                        Some(true) => "text-green-500",
                        Some(false) => "text-red-500",
                        None => "text-gray-400",
                    }>
                        {move || verification_badge_text(
                            verified.get(),
                            decode_error.get() || novel_decode_error.get(),
                            !content_load_error.get().is_empty(),
                        )}
                    </span>
                    <span lang="en" class="text-gray-500 border border-gray-500/20 px-1">{ct_bad.to_uppercase()}</span>
                </div>
                <span class="text-green-500 font-mono">{price} " JPYC"</span>
            </div>
        </div>
    }
}
