use crate::auth::api_fetch;
#[cfg(target_arch = "wasm32")]
use crate::config::format_local_datetime;
use crate::config::{API_BASE, EXPORT_FILENAME, EXPORT_PARSE_ERROR};
use crate::models::DataExport;
use crate::moderation_helpers::{BusyGuard, claim_submission};
use crate::ui::{datetime_content, error_lang};
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use web_sys::{Blob, BlobPropertyBag};

/// エクスポート成功時に `export-status` へ出す文言を組み立てる。
/// 型として読めないレスポンスを「0 件」成功にせず、固定エラーを返す。
/// エラー時は `export-error` にのみ表示し、`export-status` は空のままにする。
pub(crate) fn export_status_message(payload: &serde_json::Value) -> Result<String, String> {
    let data = serde_json::from_value::<DataExport>(payload.clone())
        .map_err(|_| EXPORT_PARSE_ERROR.to_string())?;
    Ok(format!(
        "エクスポート完了: {} 件のレコードをダウンロードしました。",
        data.record_count()
    ))
}

/// エクスポートの生成日時を集計カードと同じ整形書式で表示する（非 wasm は生 ISO を保持）。
#[cfg(target_arch = "wasm32")]
pub(crate) fn format_export_generated_at(iso: &str) -> String {
    format_local_datetime(iso)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn format_export_generated_at(iso: &str) -> String {
    iso.to_string()
}

/// `sub` は識別子なので先頭8文字だけを出す。全文・生 JWT・トークンハッシュは一切描画しない。
pub(crate) fn short_hash(value: &str, count: usize) -> String {
    value.chars().take(count).collect()
}

pub(crate) fn shorten_export_sub(sub: &str) -> String {
    let mut chars = sub.chars();
    let prefix: String = chars.by_ref().take(8).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// 成功時に dedicated 要素へ出す生成日時と sub 短縮表示。解析失敗時は None。
pub(crate) fn export_status_details(payload: &serde_json::Value) -> Option<(String, String)> {
    // DataExport は #[serde(default)] のため、配列やスカラーがデフォルト値として
    // デシリアライズされる。object 以外は明示的に拒否する（fail-closed）。
    if !payload.is_object() {
        return None;
    }
    let data = serde_json::from_value::<DataExport>(payload.clone()).ok()?;
    Some((
        format_export_generated_at(&data.generated_at),
        shorten_export_sub(&data.sub),
    ))
}

/// `generated_at` の日時成分だけから安全な UTC 接尾辞 `YYYYMMDDTHHMMSSZ` を組み立てる。
/// 受け付けるのは `Z` 終わりの RFC 3339（小数秒は秒精度へ切捨て）のみ。
/// 区切り位置・ ASCII 数字・日時範囲を厳密検証し、`sub` / JWT / 本文 /
/// ユーザー入力等は一切通さない（パス区切りも生成しない、fail-closed）。
pub(crate) fn export_timestamp_suffix(iso: &str) -> Option<String> {
    let bytes = iso.as_bytes();
    if !bytes.ends_with(b"Z") || bytes.len() < 20 {
        return None;
    }
    // 末尾の `Z` を除いた日時部分。小数秒がある場合は秒精度へ丸める。
    let date_time = &bytes[..bytes.len() - 1];
    let core = if date_time.len() == 19 {
        date_time
    } else if date_time.len() > 20
        && date_time[19] == b'.'
        && date_time[20..].iter().all(|byte| byte.is_ascii_digit())
    {
        &date_time[..19]
    } else {
        return None;
    };
    const SEPARATORS: [(usize, u8); 5] = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    for (index, expected) in SEPARATORS {
        if core[index] != expected {
            return None;
        }
    }
    for (index, byte) in core.iter().enumerate() {
        if SEPARATORS.iter().any(|(position, _)| *position == index) {
            continue;
        }
        if !byte.is_ascii_digit() {
            return None;
        }
    }
    let two_digits = |at: usize| -> Option<u32> {
        std::str::from_utf8(&core[at..at + 2])
            .ok()?
            .parse::<u32>()
            .ok()
    };
    let month = two_digits(5)?;
    let day = two_digits(8)?;
    let hour = two_digits(11)?;
    let minute = two_digits(14)?;
    let second = two_digits(17)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    // 検証済みの数字と固定文字だけを並べるため機微情報は混入しない。
    let mut suffix = String::with_capacity(16);
    for (index, byte) in core.iter().enumerate() {
        if SEPARATORS.iter().any(|(position, _)| *position == index) {
            continue;
        }
        suffix.push(*byte as char);
    }
    suffix.insert(8, 'T');
    suffix.push('Z');
    Some(suffix)
}

/// `/me/export` の保存ファイル名。`generated_at` 由来の UTC 世代を付与する。
/// 欠落・不正なタイムスタンプは固定の `unknown` 接尾辞へ倒す（fail-closed）。
/// 渡す値は `generated_at` のみで、`sub` / JWT / レスポンス本文は使わない。
pub(crate) fn export_filename_from_generated_at(generated_at: &str) -> String {
    let stem = EXPORT_FILENAME
        .strip_suffix(".json")
        .unwrap_or("openillustration-export");
    match export_timestamp_suffix(generated_at) {
        Some(suffix) => format!("{stem}-{suffix}.json"),
        None => format!("{stem}-unknown.json"),
    }
}

/// ダウンロード処理の失敗箇所。JS の例外値や URL は一切保持しない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DownloadFailureStage {
    Json,
    Blob,
    ObjectUrl,
    Window,
    Document,
    Anchor,
    Click,
}

/// Blob／URL 生成を含むダウンロード失敗の固定文言を箇所別に返す純粋関数。
/// 引数に例外値・レスポンス本文・URL を取らないため機微情報が混入しない。
pub(crate) fn download_error_message(stage: DownloadFailureStage) -> &'static str {
    match stage {
        DownloadFailureStage::Json => "エクスポートの JSON 生成に失敗しました。",
        DownloadFailureStage::Blob => "エクスポートの Blob 生成に失敗しました。",
        DownloadFailureStage::ObjectUrl => "ダウンロード URL の生成に失敗しました。",
        DownloadFailureStage::Window => "ブラウザの window が利用できません。",
        DownloadFailureStage::Document => "ブラウザの document が利用できません。",
        DownloadFailureStage::Anchor => "ダウンロード要素の生成に失敗しました。",
        DownloadFailureStage::Click => "ダウンロードの開始に失敗しました。",
    }
}

/// ダウンロード開始に失敗したときに表示する固定文言。
/// JS 側の例外メッセージは機微情報を含み得るため表示には使わない。
pub(crate) fn download_start_error_message() -> &'static str {
    download_error_message(DownloadFailureStage::Click)
}

/// ダウンロード開始失敗時に、既存の固定エラー文言に添えて出す再試行案内。
/// 既存文言は変更せず、新規 dedicated 文言として追加する。
pub(crate) const EXPORT_DOWNLOAD_RETRY_HINT: &str =
    "ダウンロードが始まらない場合は、ブラウザのダウンロード許可を確認して再度お試しください。";

/// object URL を失効させるまでの保留時間（ms）。
/// 固定10秒では低速ストレージやセキュリティスキャンで保存開始を待ち切れないため、
/// ダウンロード開始後の余裕を大幅に確保する。失敗時は上記の再試行案内も出す。
pub(crate) const OBJECT_URL_REVOKE_DELAY_MS: i32 = 60_000;

/// `anchor.click()` が投げる JS 例外を Rust の `Err` へ変換して捕捉する。
/// web-sys の `click()` は例外を catch できないため、catch 付きの薄い JS ラッパーを介する。
#[wasm_bindgen(inline_js = r#"
export function click_download_anchor(anchor) {
    anchor.click();
}
"#)]
extern "C" {
    #[wasm_bindgen(catch, js_name = click_download_anchor)]
    fn click_download_anchor(anchor: &web_sys::HtmlAnchorElement) -> Result<(), JsValue>;
}

/// レスポンスの JSON をそのまま（未知のフィールドも含めて）pretty print して
/// Blob → object URL → `<a download>` で保存する。object URL はダウンロード
/// 開始後に revoke する（同期的な revoke は一部ブラウザで保存を中断するため）。
pub(crate) fn download_json_file(
    payload: &serde_json::Value,
    filename: &str,
) -> Result<(), String> {
    let text = serde_json::to_string_pretty(payload)
        .map_err(|_| download_error_message(DownloadFailureStage::Json).to_string())?;
    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(&text));
    let options = BlobPropertyBag::new();
    options.set_type("application/json");
    let blob = Blob::new_with_str_sequence_and_options(&parts, &options)
        .map_err(|_| download_error_message(DownloadFailureStage::Blob).to_string())?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)
        .map_err(|_| download_error_message(DownloadFailureStage::ObjectUrl).to_string())?;

    let window = web_sys::window()
        .ok_or_else(|| download_error_message(DownloadFailureStage::Window).to_string())?;
    let document = window
        .document()
        .ok_or_else(|| download_error_message(DownloadFailureStage::Document).to_string())?;
    let anchor = document
        .create_element("a")
        .map_err(|_| download_error_message(DownloadFailureStage::Anchor).to_string())?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| download_error_message(DownloadFailureStage::Anchor).to_string())?;
    anchor.set_href(&url);
    anchor.set_download(filename);
    // Firefox 等では DOM に繋がっていないアンカーの click が無視されることがある。
    let body = document.body();
    if let Some(body) = &body {
        let _ = body.append_child(&anchor);
    }
    // click が例外を投げても Err に変換して保持する。アンカーの後始末と
    // object URL の revoke 予約は失敗時も済ませてから呼び出し元へ返す。
    let click_result =
        click_download_anchor(&anchor).map_err(|_| download_start_error_message().to_string());
    if let Some(body) = &body {
        let _ = body.remove_child(&anchor);
    }

    let url_to_revoke = url.clone();
    let revoke = Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&url_to_revoke);
    });
    // 保存が開始される前に revoke するとダウンロードがキャンセルされるため遅延させる。
    // 旧実装の固定10秒では低速ストレージやセキュリティスキャンで保存開始を待ち切れ
    // なかったため、十分な余裕（OBJECT_URL_REVOKE_DELAY_MS）へ延長する。
    // 開始自体が失敗した場合は呼び出し側で再試行案内も表示する。
    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
        revoke.unchecked_ref(),
        OBJECT_URL_REVOKE_DELAY_MS,
    );

    click_result?;
    Ok(())
}

/// R5-04: 認証トークン付きで `GET /me/export` を呼び、レスポンスを JSON ファイルとして保存する。
/// 401 は「ログインが必要です」、それ以外の HTTP エラーは status だけを表示し、
/// レスポンス本文（機微情報）は画面へ出さない。
#[component]
pub(crate) fn ExportMyData(token: String) -> impl IntoView {
    let (error, set_error) = signal(String::new());
    let (status, set_status) = signal(String::new());
    let (busy, set_busy) = signal(false);
    // 成功時にだけ出す dedicated 要素。生 ISO / 全文 sub / トークンは保持しない。
    let (generated_at, set_generated_at) = signal(String::new());
    let (sub_label, set_sub_label) = signal(String::new());
    // ダウンロード開始失敗のときだけ出す dedicated 案内（既存エラー文言は不変）。
    let (download_hint, set_download_hint) = signal(String::new());
    let token_stored = StoredValue::new(token);

    let on_export = move |_| {
        // R2-BUSY: disabled が DOM へ反映される前に届く2回目のクリックも
        // claim_submission で同期に排除し、/me/export を1本だけにする。
        if !claim_submission(busy.get()) {
            return;
        }
        let token = token_stored.get_value();
        set_error.set(String::new());
        set_status.set(String::new());
        set_generated_at.set(String::new());
        set_sub_label.set(String::new());
        set_download_hint.set(String::new());
        set_busy.set(true);
        spawn_local(async move {
            // 成否いずれの分岐でもスコープ離脱時の Drop で busy を解除する。
            let _release = BusyGuard(set_busy);
            let result: Result<String, String> = async {
                let response = api_fetch(
                    |jwt| {
                        let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                        Request::get(&format!("{}/me/export", API_BASE))
                            .header("Authorization", &format!("Bearer {}", jwt))
                    },
                    true,
                )
                .await
                .map_err(|_| "ネットワークエラーが発生しました。".to_string())?;
                if response.status() == 401 {
                    return Err("ログインが必要です".to_string());
                }
                if !response.ok() {
                    return Err(format!(
                        "エクスポートに失敗しました (HTTP {}).",
                        response.status()
                    ));
                }
                let payload: serde_json::Value = response
                    .json()
                    .await
                    .map_err(|_| "エクスポートの解析に失敗しました。".to_string())?;
                // 型定義で後方互換を確認し、画面には件数だけを出す。
                // 解析失敗時は「0 件」成功にせず、固定エラーだけを表示する。
                let message = export_status_message(&payload)?;
                if let Some((formatted, sub)) = export_status_details(&payload) {
                    set_generated_at.set(formatted);
                    set_sub_label.set(sub);
                }
                // R2-P2-DOCS: 保存ファイル名は generated_at 由来の UTC 世代を付与する。
                // payload から読み取るのは生成日時だけとし、sub / JWT / 本文は渡さない。
                let raw_generated_at = payload
                    .get("generated_at")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let filename = export_filename_from_generated_at(raw_generated_at);
                download_json_file(&payload, &filename)?;
                Ok(message)
            }
            .await;
            // busy 解除は BusyGuard の Drop へ一本化（手動 set_busy(false) は削除）。
            // リリース wasm は無ログ方針。EXPORT_RESULT の出力は dev-console
            // feature を明示指定した開発ビルドだけに限定する（詳細設計・メトリクス方針と一致）。
            #[cfg(feature = "dev-console")]
            web_sys::console::log_1(
                &format!(
                    "EXPORT_RESULT ok={} value={:?}",
                    result.is_ok(),
                    result.as_ref().ok()
                )
                .into(),
            );
            match result {
                Ok(message) => set_status.set(message),
                Err(message) => {
                    // 開始失敗のときだけ、既存固定文言に加えて再試行案内を出す。
                    if message == download_start_error_message() {
                        set_download_hint.set(EXPORT_DOWNLOAD_RETRY_HINT.to_string());
                    }
                    // 前回成功の生成日時/sub を残さない（失敗時は両要素を消す契約）。
                    set_generated_at.set(String::new());
                    set_sub_label.set(String::new());
                    set_error.set(message);
                }
            }
        });
    };

    view! {
        <div class="space-y-2 text-right">
            <button
                type="button"
                on:click=on_export
                disabled=busy
                aria-label=move || if busy.get() { "エクスポート中" } else { "データをエクスポート" }
                aria-busy=move || if busy.get() { "true" } else { "false" }
                data-testid="export-my-data"
                class="py-3 px-6 border border-white/20 text-[10px] uppercase tracking-widest hover:bg-white/10 transition-colors disabled:opacity-50"
            >
                {move || if busy.get() { "エクスポート中..." } else { "データをエクスポート" }}
            </button>
            <Show when=move || !download_hint.get().is_empty() fallback=|| ()>
                <p data-testid="export-download-hint" lang="ja" class="text-xs text-gray-400">
                    {move || download_hint.get()}
                </p>
            </Show>
            <Show when=move || !error.get().is_empty() fallback=|| ()>
                <p role="alert" data-testid="export-error" lang=move || error_lang(&error.get()) class="text-xs text-red-500">
                    {move || error.get()}
                </p>
            </Show>
            <Show when=move || error.get() == "ログインが必要です" fallback=|| ()>
                <p data-testid="export-relogin-hint" role="status" aria-live="polite"
                    lang="ja" class="text-xs text-gray-400 mb-2">
                    "LOG OUT からログアウトし、再度 JPKI でログインしてください。"
                </p>
            </Show>
            <Show when=move || !status.get().is_empty() fallback=|| ()>
                <p role="status" data-testid="export-status" lang=move || error_lang(&status.get()) class="text-xs text-gray-400">
                    {move || status.get()}
                </p>
            </Show>
            <Show when=move || !generated_at.get().is_empty() fallback=|| ()>
                <p data-testid="export-generated-at" lang=move || error_lang(&generated_at.get()) class="text-xs text-gray-400">
                    <span lang="en">"GENERATED_AT: "</span> {move || datetime_content(generated_at.get())}
                </p>
            </Show>
            <Show when=move || !sub_label.get().is_empty() fallback=|| ()>
                <p data-testid="export-sub" class="text-xs text-gray-400">
                    <span lang="en">"SUB: "</span> {move || sub_label.get()}
                </p>
            </Show>
        </div>
    }
}
