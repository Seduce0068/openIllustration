use crate::auth::{api_fetch, api_fetch_request};
use crate::config::{API_BASE, EventClosure, RETRY_LATER_MESSAGE};
use crate::content_viewer::PUBLIC_STATS_STALE_MESSAGE;
use crate::export::short_hash;
use crate::markdown::{render_moderation_stats_html, render_public_mod_stats_html};
use crate::models::{ModerationStats, PublicModerationStats, Report};
use crate::moderation_helpers::{
    BusyGuard, MOD_STATS_FORBIDDEN_MESSAGE, PUBLIC_STATS_FRESHNESS_MAX_AGE_MS,
    PUBLIC_STATS_UNAUTHORIZED, REPORT_CID_MAX_LEN, REPORT_REASON_MAX_LEN, REPORTS_FORBIDDEN,
    REPORTS_PARSE_ERROR, REPORTS_RELOGIN_HINT, REPORTS_UNAUTHORIZED, StatsFailure, VOTE_NOTICE,
    claim_submission, public_stats_is_stale_with_server_now, report_reason_byte_error,
    reports_error_message, stats_error_message, validate_report_input, vote_error_message,
};
use crate::query::{current_content_query, parse_content_query, should_apply_response, url_encode};
use crate::ui::{error_lang, retry_control};
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::Cell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use web_sys::RequestCredentials;

#[component]
pub(crate) fn Moderation<O>(token: String, user_hash: String, on_open_content: O) -> impl IntoView
where
    O: Fn(String) + 'static + Clone + Send,
{
    // ContentViewer の Report ボタンから渡された CID を通報フォームへプリフィルする。
    let initial_cid = parse_content_query(&current_content_query()).report_cid;
    let (cid, set_cid) = signal(initial_cid);
    let (reason, set_reason) = signal(String::new());
    let (status, set_status) = signal(String::new());
    // 送信失敗は dedicated role="alert" で告知する。成功・進捗は status のまま。
    let (report_failed, set_report_failed) = signal(String::new());
    // 空入力で送信を止めた理由を role=alert で読み上げる（送信前に検証する）。
    let (report_validation_error, set_report_validation_error) = signal(String::new());
    // 検証失敗フィールドを識別し、aria-invalid / aria-describedby を関連付ける。
    let (report_cid_invalid, set_report_cid_invalid) = signal(false);
    let (report_reason_invalid, set_report_reason_invalid) = signal(false);
    let (reports, set_reports) = signal(Vec::<Report>::new());
    // 投票一覧の取得失敗を明示する。失敗しても reports は空にせず既存データを維持し、
    // 空状態を「保留投票なし」と誤表示しない。
    let (reports_error, set_reports_error) = signal(String::new());
    // 投票一覧の「再読み込み」押下でマウント時 Effect を再加熱するためのトリガ。
    let (reports_reload, set_reports_reload) = signal(0u32);
    // R5-09: 透明性ダッシュボードの集計表示状態。
    // 初期表示では取得せず、中立的なボタンの押下時にだけプローブする。
    let (stats_html, set_stats_html) = signal(String::new());
    let (stats_error, set_stats_error) = signal(String::new());
    let (stats_loaded, set_stats_loaded) = signal(false);
    // ADR-0008 段階2: 認証済み利用者向けの公開集計。オプインとは独立にマウント時に取得し、
    // 一般画面へ無条件に描画する。既存の運用者パネル状態（stats_authorized/toggle/loaded）は触らない。
    let (public_stats_html, set_public_stats_html) = signal(String::new());
    let (public_stats_error, set_public_stats_error) = signal(String::new());
    let (public_stats_loaded, set_public_stats_loaded) = signal(false);
    // 公開集計の鮮度警告と明示的な「更新」トリガ。オプイン集計の状態とは独立。
    let (public_stats_stale, set_public_stats_stale) = signal(false);
    // 一覧と同じレスポンス世代。マウント取得と「更新」押下が重なっても最新だけを採用する。
    let public_stats_generation = Rc::new(Cell::new(0u64));
    // 「更新」ボタンの連打抑止。マウント取得では busy を立てず、押下時だけ立てる。
    let (public_stats_busy, set_public_stats_busy) = signal(false);
    // 運用者パネルのマウント条件。`/mod/stats` が 200 を返したというサーバ応答だけを根拠にし、
    // トークン内容やクライアント状態から運用者を推測しない。
    let (stats_authorized, set_stats_authorized) = signal(false);
    // 403 のときだけオプインボタンの説明として出す dedicated status の表示状態。
    let (stats_forbidden, set_stats_forbidden) = signal(false);
    let (stats_busy, set_stats_busy) = signal(false);
    // 投票結果のフィードバック。成功通知と失敗エラーは固定文言のみを表示する。
    let (vote_error, set_vote_error) = signal(String::new());
    let (vote_notice, set_vote_notice) = signal(String::new());
    // 通報・投票の二重送信を防ぐガード。favorite_busy と同じく、
    // 送信開始時に true、レスポンス処理完了後（成否・panic 問わず）に false へ戻す。
    let (report_busy, set_report_busy) = signal(false);
    let (vote_busy, set_vote_busy) = signal(false);

    let token_stored = StoredValue::new(token);
    let user_hash_stored = StoredValue::new(user_hash);

    // popstate では report_cid を cid signal へ同期する。View が MODERATION のまま
    // 履歴条目だけが入れ替わっても通報フォームのプリフィルが古く残らないようにする。
    // 履歴の追記は行わず、URL を読んで signal を更新するだけ（Dashboard と同じ契約）。
    let mod_cid_listener: StoredValue<Option<EventClosure>, LocalStorage> =
        StoredValue::new_local(None);
    let mod_cid_popstate: EventClosure = Closure::new(move |_: web_sys::Event| {
        set_cid.set(parse_content_query(&current_content_query()).report_cid);
    });
    if let Some(window) = web_sys::window() {
        let _ = window.add_event_listener_with_callback(
            "popstate",
            mod_cid_popstate.as_ref().unchecked_ref(),
        );
        mod_cid_listener.set_value(Some(mod_cid_popstate));
    }
    on_cleanup(move || {
        let mut taken = None;
        mod_cid_listener.update_value(|slot| taken = slot.take());
        if let (Some(listener), Some(window)) = (taken, web_sys::window()) {
            let _ = window
                .remove_event_listener_with_callback("popstate", listener.as_ref().unchecked_ref());
        }
    });

    let fetch_reports = move || {
        let token = token_stored.get_value();
        spawn_local(async move {
            match api_fetch(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::get(&format!("{}/mod/reports", API_BASE))
                        .header("Authorization", &format!("Bearer {}", jwt))
                },
                true,
            )
            .await
            {
                Ok(response) if response.ok() => match response.json::<Vec<Report>>().await {
                    Ok(data) => {
                        // 成功時のみ一覧を更新し、前回のエラーを消す。
                        set_reports.set(data);
                        set_reports_error.set(String::new());
                    }
                    Err(_) => {
                        // 解析失敗: 既存データは維持し、固定文言のみ表示する。
                        set_reports_error.set(REPORTS_PARSE_ERROR.to_string());
                    }
                },
                Ok(response) => {
                    // 401 は再ログイン案内、403 は「運用者のみ」の中立文言へ分岐する。
                    // いずれもサーバー本文や生エラーは出さない。
                    let status = response.status();
                    set_reports_error.set(match status {
                        401 => REPORTS_UNAUTHORIZED.to_string(),
                        403 => REPORTS_FORBIDDEN.to_string(),
                        429 => RETRY_LATER_MESSAGE.to_string(),
                        _ => reports_error_message(Some(status)),
                    });
                }
                Err(_) => {
                    // ネットワークエラー: 生エラーは出さず固定文言を表示する。
                    set_reports_error.set(reports_error_message(None));
                }
            }
        });
    };

    Effect::new(move |_| {
        let _ = reports_reload.get();
        fetch_reports();
    });

    // ADR-0008 段階2: 認証済み利用者向けの公開集計をマウント時に取得する。
    // オプイン押下を待たず、一般画面へ無条件に描画するためのデータ取得。
    // 「更新」ボタンの押下でも同じ経路を通り、オプイン集計（/mod/stats）には触れない。
    // 世代カウンタは一覧と同じ契約（should_apply_response）で、遅れて届いた古い応答を捨てる。
    let fetch_public_stats = move |clear_busy: bool| {
        let generation_cell = Rc::clone(&public_stats_generation);
        let response_generation = generation_cell.get() + 1;
        generation_cell.set(response_generation);
        let token = token_stored.get_value();
        spawn_local(async move {
            // 「更新」由来のときだけ busy を解除する（マウント取得は busy を立てない）。
            let _release = clear_busy.then(|| BusyGuard(set_public_stats_busy));
            match api_fetch(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::get(&format!("{}/mod/stats/public", API_BASE))
                        .header("Authorization", &format!("Bearer {}", jwt))
                },
                true,
            )
            .await
            {
                Ok(response) if response.ok() => {
                    match response.json::<PublicModerationStats>().await {
                        Ok(stats) => {
                            if should_apply_response(generation_cell.get(), response_generation) {
                                set_public_stats_html.set(render_public_mod_stats_html(&stats));
                                set_public_stats_error.set(String::new());
                                set_public_stats_loaded.set(true);
                                // GENERATED_AT の鮮度だけを警告し、オプイン集計の状態は変更しない。
                                set_public_stats_stale.set(public_stats_is_stale_with_server_now(
                                    &stats.generated_at,
                                    &stats.server_now,
                                    PUBLIC_STATS_FRESHNESS_MAX_AGE_MS,
                                ));
                            }
                        }
                        Err(_) => {
                            if should_apply_response(generation_cell.get(), response_generation) {
                                // 解析エラーの詳細（フィールド名・位置・生エラー）は出さず、
                                // 運用者向け /mod/stats と同じ Parse 分類の固定文言を表示する。
                                set_public_stats_html.set(String::new());
                                set_public_stats_loaded.set(false);
                                set_public_stats_stale.set(false);
                                set_public_stats_error
                                    .set(stats_error_message(StatsFailure::Parse).to_string());
                            }
                        }
                    }
                }
                // 401 は再ログインが必要なため専用固定文言＋LOG OUT 案内を出す。
                // 403 / 5xx / ネットワークエラーは従来どおり取得失敗文言を維持する。
                // いずれも生情報やステータス詳細は出さない。
                Ok(response) if response.status() == 401 => {
                    if should_apply_response(generation_cell.get(), response_generation) {
                        set_public_stats_html.set(String::new());
                        set_public_stats_loaded.set(false);
                        set_public_stats_stale.set(false);
                        set_public_stats_error.set(PUBLIC_STATS_UNAUTHORIZED.to_string());
                    }
                }
                _ => {
                    if should_apply_response(generation_cell.get(), response_generation) {
                        set_public_stats_html.set(String::new());
                        set_public_stats_loaded.set(false);
                        set_public_stats_stale.set(false);
                        set_public_stats_error
                            .set(stats_error_message(StatsFailure::Fetch).to_string());
                    }
                }
            }
        });
    };
    // 更新ボタン: disabled / aria-busy に加え、同期ガードでも連打を止める。
    let refresh_public_stats = {
        let fetch = fetch_public_stats.clone();
        move || {
            if !claim_submission(public_stats_busy.get()) {
                return;
            }
            set_public_stats_busy.set(true);
            fetch(true);
        }
    };
    Effect::new(move |_| {
        fetch_public_stats(false);
    });

    // 運用者パネルを開くためのオプイン。初期表示では /mod/stats を 1 本も送らず、
    // 中立的な文言のボタンが押されたときだけ認証付きでプローブする。
    // 二重クリックは claim_submission で同期に排除し、BusyGuard で確実に解除する。
    let fetch_stats = move || {
        if !claim_submission(stats_busy.get()) {
            return;
        }
        set_stats_busy.set(true);
        // 新しい試行では前回の 403 案内を消し、応答に応じて再度設定する。
        set_stats_forbidden.set(false);
        let token = token_stored.get_value();
        spawn_local(async move {
            let _release = BusyGuard(set_stats_busy);
            match api_fetch(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::get(&format!("{}/mod/stats", API_BASE))
                        .header("Authorization", &format!("Bearer {}", jwt))
                },
                true,
            )
            .await
            {
                Ok(response) if response.ok() => match response.json::<ModerationStats>().await {
                    Ok(stats) => {
                        set_stats_html.set(render_moderation_stats_html(&stats));
                        set_stats_error.set(String::new());
                        set_stats_forbidden.set(false);
                        set_stats_loaded.set(true);
                        // 200 応答のみを運用者判定の根拠にしてパネルをマウントする。
                        set_stats_authorized.set(true);
                    }
                    Err(_) => {
                        // 200 が返った時点で運用者と判定し、パネル内へ固定文言のみ表示する。
                        // 解析エラーの詳細（フィールド名・位置・生エラー）は出さない。
                        set_stats_html.set(String::new());
                        set_stats_loaded.set(false);
                        set_stats_error.set(stats_error_message(StatsFailure::Parse).to_string());
                        set_stats_forbidden.set(false);
                        set_stats_authorized.set(true);
                    }
                },
                Ok(response) if response.status() == 403 => {
                    // 403 ではパネルを開かず、オプインボタンに紐付く dedicated status で案内する。
                    // サーバー本文は一切使わず固定文言だけを表示する。
                    set_stats_html.set(String::new());
                    set_stats_error.set(String::new());
                    set_stats_loaded.set(false);
                    set_stats_authorized.set(false);
                    set_stats_forbidden.set(true);
                }
                Ok(response) => {
                    set_stats_html.set(String::new());
                    set_stats_loaded.set(false);
                    set_stats_forbidden.set(false);
                    set_stats_error.set(format!(
                        "集計の取得に失敗しました (HTTP {}).",
                        response.status()
                    ));
                }
                Err(_) => {
                    // ネットワークエラーの生情報は出さず固定文言のみ表示する。
                    set_stats_html.set(String::new());
                    set_stats_loaded.set(false);
                    set_stats_forbidden.set(false);
                    set_stats_error.set(stats_error_message(StatsFailure::Fetch).to_string());
                }
            }
        });
    };

    let submit_report = move |_| {
        // 同期ガード: DOM の disabled 反映前に届く2回目のクリックもここで止める。
        if !claim_submission(report_busy.get()) {
            return;
        }
        // 新しい試行では前回の送信失敗と入力検証フラグを消す。
        set_report_failed.set(String::new());
        set_report_cid_invalid.set(false);
        set_report_reason_invalid.set(false);
        let cid = cid.get();
        let reason = reason.get();
        // POST 前に空入力を止める。検証エラーは role=alert で読み上げる。
        // 既存の "Report failed." 固定文言は成否の通知として変更しない。
        if let Err(message) = validate_report_input(&cid, &reason) {
            // 空だったフィールドをすべて invalid とし、エラー要素を aria-describedby で参照する。
            // 純粋関数は先に CID を返すが、両方空のとき理由側も告知しないと再 Submit を強いる。
            let cid_empty = cid.trim().is_empty();
            let reason_empty = reason.trim().is_empty();
            set_report_cid_invalid.set(cid_empty);
            set_report_reason_invalid.set(reason_empty);
            let message = if cid_empty && reason_empty {
                "対象 CID と通報理由を入力してください。"
            } else {
                message
            };
            set_report_validation_error.set(message.to_string());
            set_status.set(String::new());
            return;
        }
        // 理由も UTF-8 バイト契約を通信前にゲートする（maxlength は UTF-16 では守れない）。
        if let Some(error) = report_reason_byte_error(&reason) {
            set_report_cid_invalid.set(false);
            set_report_reason_invalid.set(true);
            set_report_validation_error.set(error.to_string());
            set_status.set(String::new());
            return;
        }
        set_report_validation_error.set(String::new());
        set_report_cid_invalid.set(false);
        set_report_reason_invalid.set(false);
        set_report_busy.set(true);
        let token = token_stored.get_value();
        // 送信開始時にも失敗表示を消し、進捗は status へ出す。
        set_report_failed.set(String::new());
        set_status.set("通報を送信中...".to_string());
        spawn_local(async move {
            // 成否いずれのアームでもスコープ離脱時の Drop で busy を解除する（panic=abort に非依存）。
            let _release = BusyGuard(set_report_busy);
            let res = api_fetch_request(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::post(&format!("{}/mod/report", API_BASE))
                        .header("Authorization", &format!("Bearer {}", jwt))
                        .credentials(RequestCredentials::Include)
                        .json(&serde_json::json!({
                            "report_id": 0,
                            "target_cid": cid,
                            "reason": reason,
                            "status": "Pending"
                        }))
                },
                true,
            )
            .await;
            match res {
                Ok(r) if r.ok() => {
                    set_status.set("Report accepted. Content marked Reported.".to_string());
                    fetch_reports();
                }
                _ => {
                    // 失敗時は送信中ステータスを消し、do_vote と完了処理を揃える。
                    // role="alert" の "Report failed." 固定文言は変更しない。
                    set_report_failed.set("Report failed.".to_string());
                    set_status.set(String::new());
                }
            }
        });
    };

    let do_vote = move |report_id: i64, result: String| {
        // 投票一覧の取得失敗中は、古いカードが残っていても投票を受け付けない。
        if !reports_error.get_untracked().is_empty() {
            return;
        }
        // 同期ガード: DOM の disabled 反映前に届く2回目のクリックもここで止める。
        if !claim_submission(vote_busy.get()) {
            return;
        }
        set_vote_busy.set(true);
        // 新しい試行では前回の通知・エラーを必ず消す。
        set_vote_error.set(String::new());
        set_vote_notice.set(String::new());
        // submit_report と同じく、送信開始を固定文言で通知する。
        // 成功・失敗が決まったら通知（vote_notice / vote_error）へ切り替える。
        set_status.set("投票を送信中...".to_string());
        let token = token_stored.get_value();
        let user_hash = user_hash_stored.get_value();
        spawn_local(async move {
            // 成否いずれのアームでもスコープ離脱時の Drop で busy を解除する（panic=abort に非依存）。
            let _release = BusyGuard(set_vote_busy);
            let mock_signature = vec![0u8; 256];
            let res = api_fetch_request(
                |jwt| {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::post(&format!("{}/mod/vote", API_BASE))
                        .header("Authorization", &format!("Bearer {}", jwt))
                        .credentials(RequestCredentials::Include)
                        .json(&serde_json::json!({
                            "report_id": report_id,
                            "juror_hash": user_hash,
                            "result": result,
                            "signature": mock_signature
                        }))
                },
                true,
            )
            .await;
            match res {
                Ok(r) if r.ok() => {
                    set_vote_notice.set(VOTE_NOTICE.to_string());
                    fetch_reports();
                }
                Ok(r) => {
                    set_vote_error.set(vote_error_message(Some(r.status())));
                }
                Err(_) => {
                    set_vote_error.set(vote_error_message(None));
                }
            }
            // 進捗表示を消し、通知（vote_notice / vote_error）へ切り替える。
            set_status.set(String::new());
        });
    };

    view! {
        <div class="max-w-4xl mx-auto mt-12 grid grid-cols-1 md:grid-cols-2 gap-12">
            <section data-testid="public-mod-stats" class="md:col-span-2 border border-white/10 p-8 space-y-4">
                <div class="flex items-center justify-between gap-4">
                    <h2 lang="en" class="text-xl font-bold tracking-widest uppercase">"PUBLIC STATS"</h2>
                    <button
                        type="button"
                        lang="en"
                        on:click=move |_| refresh_public_stats.clone()()
                        disabled=move || public_stats_busy.get()
                        aria-busy=move || if public_stats_busy.get() { "true" } else { "false" }
                        data-testid="public-mod-stats-refresh"
                        class="py-2 px-4 border border-white/20 text-[10px] uppercase tracking-widest hover:bg-white hover:text-black disabled:opacity-50">
                        "REFRESH PUBLIC STATS"
                    </button>
                </div>
                <Show when=move || !public_stats_error.get().is_empty() fallback=|| ()>
                    <p role="alert" data-testid="public-mod-stats-error" lang=move || error_lang(&public_stats_error.get()) class="text-xs text-red-500">
                        {move || public_stats_error.get()}
                    </p>
                </Show>
                // 401 のときだけ、既存の LOG OUT ボタンからの再ログインを案内する。
                <Show when=move || public_stats_error.get() == PUBLIC_STATS_UNAUTHORIZED fallback=|| ()>
                    <p data-testid="public-mod-stats-relogin-hint" lang="ja" class="text-xs text-gray-400">
                        "LOG OUT からログアウトし、再度 JPKI でログインしてください。"
                    </p>
                </Show>
                <Show when=move || public_stats_loaded.get() fallback=|| ()>
                    <div data-testid="public-mod-stats-content" inner_html=move || public_stats_html.get() />
                </Show>
                // GENERATED_AT が閾値を超えて古いときだけ出す鮮度警告（オプイン集計には触れない）。
                <Show when=move || public_stats_stale.get() fallback=|| ()>
                    <p role="status" data-testid="public-mod-stats-stale" lang=move || error_lang(PUBLIC_STATS_STALE_MESSAGE) class="text-[10px] text-yellow-500">
                        // 色に依存しない手がかり。既存固定文言は変更せず dedicated 要素を前置する。
                        <span data-testid="public-mod-stats-stale-icon" aria-hidden="true">"⚠ "</span>
                        {PUBLIC_STATS_STALE_MESSAGE}
                    </p>
                </Show>
            </section>
            <div data-testid="moderation-stats-optin" class="md:col-span-2 border border-white/10 p-8 space-y-4">
                <button
                    lang="en"
                    on:click=move |_| fetch_stats()
                    disabled=move || stats_busy.get()
                    aria-busy=move || if stats_busy.get() { "true" } else { "false" }
                    // 403 のときだけ dedicated status を説明として関連付ける。
                    aria-describedby=move || if stats_forbidden.get() { Some("moderation-stats-forbidden") } else { None }
                    data-testid="moderation-stats-toggle"
                    class="py-2 px-4 border border-white/20 text-[10px] uppercase tracking-widest hover:bg-white hover:text-black">
                    "SHOW STATS"
                </button>
                <Show when=move || stats_forbidden.get() fallback=|| ()>
                    <p role="status" aria-live="polite" id="moderation-stats-forbidden"
                        data-testid="moderation-stats-forbidden"
                        lang=move || error_lang(MOD_STATS_FORBIDDEN_MESSAGE)
                        class="text-xs text-yellow-500">
                        {MOD_STATS_FORBIDDEN_MESSAGE}
                    </p>
                </Show>
                <Show when=move || stats_authorized.get() fallback=|| ()>
                    <section data-testid="moderation-stats-section" class="border-t border-white/10 pt-8 space-y-4">
                        <h2 lang="en" class="text-xl font-bold tracking-widest uppercase">"TRANSPARENCY DASHBOARD"</h2>
                        <Show when=move || !stats_error.get().is_empty() fallback=|| ()>
                            <p role="alert" data-testid="moderation-stats-error" lang=move || error_lang(&stats_error.get()) class="text-xs text-red-500">
                                {move || stats_error.get()}
                            </p>
                        </Show>
                        <Show when=move || stats_loaded.get() fallback=|| ()>
                            <div data-testid="moderation-stats" inner_html=move || stats_html.get() />
                        </Show>
                    </section>
                </Show>
            </div>
            <div class="border border-white/10 p-8 space-y-6 h-fit">
                <h2 lang="en" class="text-xl font-bold tracking-widest uppercase">"Submit Report"</h2>
                <p class="text-[10px] text-gray-500">
                    <span lang="en">"Reporter: "</span> {move || short_hash(&user_hash_stored.get_value(), 8)}
                </p>
                // native required の検証バブルは使わず、aria-required + 独自 role=alert へ統一する。
                // <form on:submit> で Enter 経路も同じ submit_report 検証へ集約する。
                <form on:submit=move |ev| {
                    ev.prevent_default();
                    submit_report(());
                } class="space-y-6">
                    // aria-label は補助技術向けの既定名として維持し、<label for> で明示的に関連付ける。
                    // placeholder は例示のみでありラベル代わりには使わない。
                    <label for="report-target-cid" lang="en" class="block text-[10px] text-gray-500 uppercase tracking-widest">
                        "TARGET CID"
                    </label>
                    <input
                        id="report-target-cid"
                        type="text"
                        lang="en"
                        aria-label="TARGET CID"
                        aria-required="true"
                        aria-invalid=move || if report_cid_invalid.get() { "true" } else { "false" }
                        aria-describedby=move || if report_cid_invalid.get() { Some("report-validation-error") } else { None }
                        placeholder="TARGET CID"
                        maxlength=REPORT_CID_MAX_LEN
                        on:input=move |ev| {
                            set_cid.set(event_target_value(&ev));
                            // 訂正したら前回の検証エラーを即時解除する。共有エラー文言を消す
                            // 以上、両フィールドの invalid/aria-describedby も同時に戻す
                            // （片方だけ残すと参照先のない要素を指し続ける）。
                            set_report_cid_invalid.set(false);
                            set_report_reason_invalid.set(false);
                            set_report_validation_error.set(String::new());
                        }
                        prop:value=cid
                        class="w-full bg-black border border-white/20 p-3 text-sm"
                    />
                    <label for="report-reason" lang="en" class="block text-[10px] text-gray-500 uppercase tracking-widest">
                        "REASON"
                    </label>
                    <textarea
                        id="report-reason"
                        aria-label="REASON"
                        aria-required="true"
                        aria-invalid=move || if report_reason_invalid.get() { "true" } else { "false" }
                        aria-describedby=move || if report_reason_invalid.get() { Some("report-validation-error") } else { None }
                        placeholder="REASON"
                        maxlength=REPORT_REASON_MAX_LEN
                        on:input=move |ev| {
                            set_reason.set(event_target_value(&ev));
                            set_report_cid_invalid.set(false);
                            set_report_reason_invalid.set(false);
                            set_report_validation_error.set(String::new());
                        }
                        class="w-full bg-black border border-white/20 p-3 text-sm h-24"
                    />
                    <button type="submit" lang="en"
                        disabled=move || report_busy.get()
                        aria-busy=move || if report_busy.get() { "true" } else { "false" }
                        class="w-full py-3 border border-white hover:bg-white hover:text-black font-bold text-xs tracking-widest">
                        "SUBMIT FORENSIC REPORT"
                    </button>
                    <Show when=move || !report_validation_error.get().is_empty() fallback=|| ()>
                        <p id="report-validation-error" role="alert" data-testid="report-validation-error" lang=move || error_lang(&report_validation_error.get()) class="text-xs text-red-500">
                            {move || report_validation_error.get()}
                        </p>
                    </Show>
                </form>
                <Show when=move || !report_failed.get().is_empty() fallback=|| ()>
                    <p role="alert" data-testid="report-failed" lang=move || error_lang(&report_failed.get()) class="text-xs text-red-500">
                        {move || report_failed.get()}
                    </p>
                </Show>
                <Show when=move || !status.get().is_empty() fallback=|| ()>
                    <p role="status" lang=move || error_lang(&status.get()) class="text-xs text-gray-400">{move || status.get()}</p>
                </Show>
            </div>

            <div class="border border-white/10 p-8 space-y-6">
                <h2 lang="en" class="text-xl font-bold tracking-widest uppercase">"Jury Voting Queue"</h2>
                <Show when=move || !reports_error.get().is_empty() fallback=|| ()>
                    <p role="alert" data-testid="reports-error" lang=move || error_lang(&reports_error.get()) class="text-xs text-red-500">
                        {move || reports_error.get()}
                    </p>
                    {move || retry_control("reports", {
                        let set_reload = set_reports_reload;
                        move || set_reload.update(|n| *n += 1)
                    })}
                </Show>
                // 401 のときだけ dedicated role=status で再ログインを案内する。
                <Show when=move || reports_error.get() == REPORTS_UNAUTHORIZED fallback=|| ()>
                    <p data-testid="reports-relogin-hint" role="status" aria-live="polite"
                        lang=move || error_lang(REPORTS_RELOGIN_HINT) class="text-xs text-gray-400 mb-4">
                        {REPORTS_RELOGIN_HINT}
                    </p>
                </Show>
                <Show when=move || !vote_error.get().is_empty() fallback=|| ()>
                    <p role="alert" data-testid="vote-error" lang=move || error_lang(&vote_error.get()) class="text-xs text-red-500">
                        {move || vote_error.get()}
                    </p>
                </Show>
                <Show when=move || !vote_notice.get().is_empty() fallback=|| ()>
                    <p role="status" data-testid="vote-notice" lang=move || error_lang(&vote_notice.get()) class="text-xs text-green-500">
                        {move || vote_notice.get()}
                    </p>
                </Show>
                <div class="space-y-4">
                    <For
                        each=move || reports.get()
                        key=|report| report.report_id
                        children=move |report| {
                            let rid = report.report_id;
                            // 投票前に本文・監査を確認できるよう、target_cid から
                            // BROWSE の該当カードへディープリンクを張る（認証状態は維持）。
                            let target_cid = report.target_cid.clone();
                            let target_href = format!("/?cid={}#dashboard", url_encode(&report.target_cid));
                            let open_content = on_open_content.clone();
                            view! {
                                <div class="border border-white/5 p-4 space-y-3">
                                    <div class="flex justify-between items-center">
                                        <a
                                            href=target_href
                                            on:click=move |ev: web_sys::MouseEvent| {
                                                ev.prevent_default();
                                                open_content(target_cid.clone());
                                            }
                                            data-testid="report-target-link"
                                            class="text-[8px] text-green-500 truncate mr-2 underline hover:text-white">
                                            {report.target_cid.clone()}
                                        </a>
                                        <span lang="en" class="text-[8px] border border-red-500/20 text-red-500 px-1 uppercase">"Reported"</span>
                                    </div>
                                    // 通報理由はユーザー自由入力のため error_lang を適用せず lang を付けない。
                                    <p class="text-[10px] text-gray-300 italic"><span lang="en">"Reason: "</span><span>{report.reason.clone()}</span></p>
                                    <div class="grid grid-cols-2 gap-4">
                                        <button lang="en" on:click=move |_| do_vote(rid, "Approve".to_string())
                                            disabled=move || vote_busy.get() || !reports_error.get().is_empty()
                                            aria-busy=move || if vote_busy.get() { "true" } else { "false" }
                                            class="py-2 border border-green-500/50 text-green-500 text-[8px] hover:bg-green-500 hover:text-black transition-colors">
                                            "APPROVE (RESTORE)"
                                        </button>
                                        <button lang="en" on:click=move |_| do_vote(rid, "Reject".to_string())
                                            disabled=move || vote_busy.get() || !reports_error.get().is_empty()
                                            aria-busy=move || if vote_busy.get() { "true" } else { "false" }
                                            class="py-2 border border-red-500/50 text-red-500 text-[8px] hover:bg-red-500 hover:text-black transition-colors">
                                            "REJECT (VOTE)"
                                        </button>
                                    </div>
                                </div>
                            }
                        }
                    />
                    <Show when=move || reports.get().is_empty() && reports_error.get().is_empty() fallback=|| ()>
                        <div lang="en" class="text-center py-12 text-[10px] text-gray-400 italic">"NO_PENDING_VOTES"</div>
                    </Show>
                </div>
            </div>
        </div>
    }
}
