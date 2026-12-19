use crate::auth::api_fetch_request;
use crate::config::{
    API_BASE, MAX_UPLOAD_BYTES, UPLOAD_DESCRIPTION_MAX_LEN, UPLOAD_TAGS_MAX_LEN,
    UPLOAD_TITLE_MAX_LEN, upload_media_type,
};
use crate::moderation_helpers::{BusyGuard, claim_submission};
use crate::ui::error_lang;
use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use web_sys::{Blob, BlobPropertyBag, FormData, HtmlInputElement, RequestCredentials};

/// ファイル選択ラベルでネイティブの file input を開くキーかどうか。
/// Enter / Space のみを扱い、Space のページスクロールは呼び出し側で防ぐ。
pub(crate) fn is_file_picker_activation_key(key: &str) -> bool {
    matches!(key, "Enter" | " " | "Spacebar")
}

/// アップロード失敗時の文言を HTTP ステータスから選ぶ固定文言集合。
/// `None` はステータスを取得できなかった場合（ネットワークエラー）。
/// サーバーが返した本文や生エラーは決して表示しない。
/// 401 は再ログイン、413 はクライアント側のサイズ拒否と同じ文言を案内する。
pub(crate) fn upload_error_message(status: Option<u16>) -> String {
    match status {
        Some(401) => "再ログインが必要です。".to_string(),
        Some(413) => "ERROR: File exceeds the 10 MiB limit.".to_string(),
        Some(status) => format!("Failed to upload content (HTTP {status})."),
        None => "Network error uploading content.".to_string(),
    }
}

/// 価格の送信前検証に使う固定文言。生入力値は決め打ちで混入させない。
pub(crate) const PRICE_RANGE_ERROR: &str = "Price must be between 0 and 1000000 JPY.";

/// 選択ファイルの MIME／拡張子がサーバー受理対象外のときの送信前固定文言。
/// サーバーへ 400 の遠回りをせず、この文言を dedicated `role=alert` で告知する。
pub(crate) const UNSUPPORTED_UPLOAD_TYPE_ERROR: &str =
    "ERROR: Unsupported file type. Select a JXL or Markdown file.";

/// サーバー契約 `0..=1_000_000` の範囲外なら dedicated エラーを返す純粋関数。
/// 入力途中で丸めない `price_from_number` の分、送信直前にこれでゲートする。
pub(crate) fn price_range_error(price: i32) -> Option<&'static str> {
    if (0..=1_000_000).contains(&price) {
        None
    } else {
        Some(PRICE_RANGE_ERROR)
    }
}

/// 数値を価格として使える整数かどうかを判定する純粋関数。
///
/// `NaN` / 無限大 / 小数 / i32 範囲外は `None` とし、呼び出し側が直前の有効値を保持する。
/// 旧実装の `unwrap_or(0)` は入力途中の空文字や `e` などを 0 円へ化けていたため、
/// 失敗時に signal を書き換えないことをここで保証する。
pub(crate) fn price_from_number(value: f64) -> Option<i32> {
    if !value.is_finite()
        || value.fract() != 0.0
        || value < i32::MIN as f64
        || value > i32::MAX as f64
    {
        return None;
    }
    Some(value as i32)
}

/// 価格入力の文字列を解釈する純粋関数（単体テスト用）。
///
/// `str::parse::<f64>()` により `1e3` のような指数表記も受理し、
/// 整数判定と範囲検査は `price_from_number` へ委譲する。
/// 実 UI ではブラウザの `input.valueAsNumber` を同じ判定へ通す（下記 `on:input` を参照）。
#[cfg(test)]
pub(crate) fn parse_price_input(raw: &str) -> Option<i32> {
    price_from_number(raw.parse::<f64>().ok()?)
}

/// メタデータのバイト上限超過時に表示する固定文言。生入力値は一切混入させない。
pub(crate) const METADATA_BYTE_ERROR: &str =
    "入力が長すぎます。タイトル・説明・タグの上限を確認してください。";

/// title / description / tags の UTF-8 バイト上限を検査する純粋関数。
///
/// `tags_csv` の分割規則はサーバーの `parse_tags_field` と同じ（カンマ分割・前後の空白除去・
/// 空要素除外）。文字数ではなく [`str::len`] によるバイト数で判定するため、日本語では
/// maxlength（UTF-16）をすり抜けた入力もここで拒否できる。
pub(crate) fn metadata_byte_error(
    title: &str,
    description: &str,
    tags_csv: &str,
) -> Option<&'static str> {
    if title.len() > common::MAX_CONTENT_TITLE_BYTES {
        return Some(METADATA_BYTE_ERROR);
    }
    if description.len() > common::MAX_CONTENT_DESCRIPTION_BYTES {
        return Some(METADATA_BYTE_ERROR);
    }
    let tags: Vec<&str> = tags_csv
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .collect();
    if tags.len() > common::MAX_CONTENT_TAGS {
        return Some(METADATA_BYTE_ERROR);
    }
    if tags
        .iter()
        .any(|tag| tag.len() > common::MAX_CONTENT_TAG_BYTES)
    {
        return Some(METADATA_BYTE_ERROR);
    }
    None
}

#[component]
pub(crate) fn Upload(user_hash: String, token: String) -> impl IntoView {
    let (status, set_status) = signal(String::new());
    // 失敗は dedicated role="alert" で告知する。成功・進捗は status のまま。
    let (failed, set_failed) = signal(String::new());
    let (loading, set_loading) = signal(false);
    let (file, set_file) = signal(None::<web_sys::File>);
    let (price, set_price) = signal(100);
    let (title, set_title) = signal(String::new());
    let (description, set_description) = signal(String::new());
    let (tags, set_tags) = signal(String::new());
    // 送信前ゲートで拒否した入力を識別し、aria-invalid / aria-describedby を付与する。
    let (price_invalid, set_price_invalid) = signal(false);
    let (metadata_invalid, set_metadata_invalid) = signal(false);
    // ラベルをキーボードで操作したときに file input へclick()を渡すための参照。
    let file_input_ref = NodeRef::<leptos::html::Input>::new();

    let on_file_change = move |ev| {
        // 送信中はファイル選択を受け付けない。disabled 入力への直接設定や
        // レースで change が届いても、送信中の File シグナルを差し替えない。
        if loading.get() {
            return;
        }
        // ファイルが変わったら前回の入力検証フラグを解除する。
        set_price_invalid.set(false);
        set_metadata_invalid.set(false);
        let input: HtmlInputElement = event_target(&ev);
        if let Some(files) = input.files()
            && let Some(f) = files.get(0)
        {
            if f.size() > MAX_UPLOAD_BYTES {
                // 拒否したファイルを input からも取り除き、同じファイルを再選択できるようにする。
                input.set_value("");
                set_file.set(None);
                set_failed.set("ERROR: File exceeds the 10 MiB limit.".to_string());
                return;
            }
            set_status.set(String::new());
            // 新しいファイル選択で前回の失敗表示を消す。
            set_failed.set(String::new());
            set_file.set(Some(f));
        } else {
            // 選択解除（キャンセル）時は古い File を破棄し、送信ボタンを無効化する。
            set_file.set(None);
            set_status.set(String::new());
            set_failed.set(String::new());
        }
    };

    let sign_and_upload = move |_| {
        // R2-BUSY: ファイル/MIME/価格ゲートより前に送信中を同期で排除する。
        // disabled の DOM 反映前に届く2回目のクリックは通信開始前にここで止める。
        if !claim_submission(loading.get()) {
            return;
        }
        // 新しい試行では前回の入力検証フラグを解除し、成功時に aria-invalid を残さない。
        set_price_invalid.set(false);
        set_metadata_invalid.set(false);
        // ファイル未選択（サイズ拒否を含む）ではパニックせずエラー表示する。
        let Some(f) = file.get() else {
            set_failed.set("ERROR: Select a file first.".to_string());
            return;
        };
        // 選択ファイルの MIME／拡張子を送信前にゲートする。空ならサーバー400の
        // 遠回りをせず、専用の固定文言を dedicated role=alert で告知して通信しない。
        if upload_media_type(&f.type_(), &f.name()).is_empty() {
            set_failed.set(UNSUPPORTED_UPLOAD_TYPE_ERROR.to_string());
            return;
        }
        let user_hash = user_hash.clone();
        let token = token.clone();
        let price_val = price.get();
        let title_val = title.get();
        let description_val = description.get();
        let tags_val = tags.get();
        // 送信直前にサーバー契約 0..=1_000_000 をゲートする。入力中に黙って丸めない
        // 経路を維持するため、範囲外はここで固定文言を出して通信を開始しない。
        if let Some(error) = price_range_error(price_val) {
            set_price_invalid.set(true);
            set_failed.set(error.to_string());
            return;
        }
        // メタデータも通信前に UTF-8 バイト契約でゲートする。HTML の maxlength は
        // UTF-16 単位のため日本語では守れず、ここで拒否すれば HTTP は 0 本のまま。
        if let Some(error) = metadata_byte_error(&title_val, &description_val, &tags_val) {
            set_metadata_invalid.set(true);
            set_failed.set(error.to_string());
            return;
        }
        set_loading.set(true);
        // 新しい試行では前回の失敗を消し、進捗は status のまま通知する。
        set_failed.set(String::new());
        set_status.set("監査証跡を生成中...".to_string());

        // 失敗時に表示する文言は固定文字列のみ（生データ・機微情報は出さない）。
        // HTTP エラー／ネットワークエラーは upload_error_message に統一する。
        const PREPARE_ERROR: &str = "アップロードの準備に失敗しました。";
        const RESPONSE_ERROR: &str = "アップロード結果の読み取りに失敗しました。";

        spawn_local(async move {
            // 成否いずれの分岐でもスコープ離脱時の Drop で loading を解除する。
            let _release = BusyGuard(set_loading);
            // 準備・通信の各段を Result で伝播させ、パニックで loading が戻らない事故を防ぐ。
            let outcome: Result<String, &'static str> = async move {
                let array_buffer = wasm_bindgen_futures::JsFuture::from(f.array_buffer())
                    .await
                    .map_err(|_| PREPARE_ERROR)?;
                let bytes = js_sys::Uint8Array::new(&array_buffer).to_vec();

                let mock_signature = vec![0u8; 256];

                let form_data = FormData::new().map_err(|_| PREPARE_ERROR)?;
                let media_type = upload_media_type(&f.type_(), &f.name());
                let options = BlobPropertyBag::new();
                options.set_type(media_type);
                let blob = Blob::new_with_u8_array_sequence_and_options(
                    &js_sys::Array::of1(&js_sys::Uint8Array::from(&bytes[..]).into()),
                    &options,
                )
                .map_err(|_| PREPARE_ERROR)?;
                form_data
                    .append_with_blob_and_filename("file", &blob, &f.name())
                    .map_err(|_| PREPARE_ERROR)?;
                form_data
                    .append_with_str("owner_hash", &user_hash)
                    .map_err(|_| PREPARE_ERROR)?;
                form_data
                    .append_with_str("price", &price_val.to_string())
                    .map_err(|_| PREPARE_ERROR)?;
                // 任意メタデータ。未入力でも1フィールド送り、サーバー側で空値として扱う。
                form_data
                    .append_with_str("title", &title_val)
                    .map_err(|_| PREPARE_ERROR)?;
                form_data
                    .append_with_str("description", &description_val)
                    .map_err(|_| PREPARE_ERROR)?;
                // tags はカンマ区切り1フィールド（サーバー側の共通インターフェース）。
                form_data
                    .append_with_str("tags", &tags_val)
                    .map_err(|_| PREPARE_ERROR)?;
                let sig_blob = Blob::new_with_u8_array_sequence(&js_sys::Array::of1(
                    &js_sys::Uint8Array::from(&mock_signature[..]).into(),
                ))
                .map_err(|_| PREPARE_ERROR)?;
                form_data
                    .append_with_blob("signature", &sig_blob)
                    .map_err(|_| PREPARE_ERROR)?;

                // ボディは試行ごとに FormData を複製して作り直す（消費済みの再利用を避ける）。
                // credentials は api_fetch_request が自動付与しないためここで指定する。
                let make = |jwt: &str| -> Result<Request, gloo_net::Error> {
                    let jwt = if jwt.is_empty() { token.as_str() } else { jwt };
                    Request::post(&format!("{}/content/upload", API_BASE))
                        .header("Authorization", &format!("Bearer {}", jwt))
                        .credentials(RequestCredentials::Include)
                        .body(form_data.clone())
                };
                // 既存契約どおり、ボディ生成の失敗は送信前に PREPARE_ERROR へ写像する。
                let _ = make(&token).map_err(|_| PREPARE_ERROR)?;
                let response = match api_fetch_request(make, true).await {
                    Ok(response) => response,
                    // ネットワークエラーも固定文言へ統一（生エラーは出さない）。
                    Err(_) => return Ok(upload_error_message(None)),
                };

                if !response.ok() {
                    return Ok(upload_error_message(Some(response.status())));
                }
                let cid = response
                    .json::<String>()
                    .await
                    .map_err(|_| RESPONSE_ERROR)?;
                Ok(format!("SUCCESS: Content registered as {}", cid))
            }
            .await;

            match outcome {
                // 成功は "SUCCESS:" で始まるため status へ。それ以外の Ok は
                // upload_error_message の固定エラー文言なので failed へ振り分ける（文言は不変）。
                Ok(message) if message.starts_with("SUCCESS:") => set_status.set(message),
                Ok(message) => set_failed.set(message),
                Err(message) => set_failed.set(message.to_string()),
            }
            // finally 相当の解除は BusyGuard の Drop が担う（手動 set_loading(false) は削除）。
        });
    };

    view! {
        <div class="max-w-2xl mx-auto mt-12 border border-white/10 p-8">
            <h2 lang="en" class="text-xl font-bold mb-6 tracking-widest uppercase">"Forensic Upload Engine"</h2>
            <div class="space-y-6">
                <div class="border-2 border-dashed border-white/20 p-12 text-center hover:border-white/40 transition-colors">
                    // 視覚的に隠すがタブ停止点にはしない（ラベル側を唯一のタブ停止点にする）。
                    <input type="file" on:change=on_file_change
                        disabled=move || loading.get()
                        accept=".jxl,.md,.markdown,.txt,image/jxl,text/markdown"
                        node_ref=file_input_ref
                        tabindex="-1"
                        aria-hidden="true"
                        class="absolute h-px w-px overflow-hidden whitespace-nowrap border-0 p-0 clip-[rect(0,0,0,0)]"
                        id="file-upload" />
                    <label for="file-upload"
                        lang="en"
                        aria-label=move || match file.get() {
                            Some(ref selected) => format!("SELECTED: {}", selected.name()),
                            None => "SELECT JXL OR MARKDOWN".to_string(),
                        }
                        role="button"
                        tabindex=move || if loading.get() { -1 } else { 0 }
                        aria-disabled=move || if loading.get() { "true" } else { "false" }
                        on:keydown=move |ev: web_sys::KeyboardEvent| {
                            if loading.get() {
                                ev.prevent_default();
                                return;
                            }
                            if is_file_picker_activation_key(&ev.key()) {
                                ev.prevent_default();
                                if let Some(input) = file_input_ref.get() {
                                    input.click();
                                }
                            }
                        }
                        class=move || format!(
                            "{} {}",
                            if loading.get() {
                                "cursor-not-allowed opacity-50 pointer-events-none"
                            } else {
                                "cursor-pointer"
                            },
                            "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-white"
                        )>
                        {move || file.get().map(|f| f.name()).unwrap_or_else(|| "SELECT JXL OR MARKDOWN".to_string())}
                    </label>
                </div>

                <div class="space-y-2">
                    <label for="upload-price" lang="en" class="text-[10px] text-gray-500 uppercase tracking-widest">"Support Price (JPYC)"</label>
                    <input type="number"
                        id="upload-price"
                        name="price"
                        min="0"
                        max="1000000"
                        aria-invalid=move || if price_invalid.get() { "true" } else { "false" }
                        aria-describedby=move || if price_invalid.get() { Some("upload-failed") } else { None }
                        on:input=move |ev| {
                            // 実挙動: ブラウザ自身の数値解釈（valueAsNumber）を使うため、
                            // "1e3" のような指数表記の貼り付けは 1000 として受理される。
                            // 一方、対話入力中の "1e" / "-" 等は valueAsNumber が NaN となり、
                            // price_from_number が None を返すため signal は更新しない（直前値を保持）。
                            // 有限・整数・i32 範囲内のみ受理し、受理時は丸めずに保持する。
                            // 範囲外は送信前ゲートで拒否する。
                            let Some(target) = ev.target() else {
                                return;
                            };
                            let Ok(input) = target.dyn_into::<HtmlInputElement>() else {
                                return;
                            };
                            if let Some(value) = price_from_number(input.value_as_number()) {
                                set_price.set(value);
                            }
                            // 訂正したら前回の価格エラーを即時解除する。
                            set_price_invalid.set(false);
                            set_failed.set(String::new());
                        }
                        prop:value=price
                        class="w-full bg-black border border-white/20 p-4 text-xl font-mono text-green-500" />
                </div>

                <div class="space-y-1">
                    <label for="upload-title" lang="en" class="block text-[10px] text-gray-500 uppercase tracking-widest">
                        "Title (optional)"
                    </label>
                    <input
                        id="upload-title"
                        name="title"
                        type="text"
                        lang="en"
                        maxlength=UPLOAD_TITLE_MAX_LEN
                        placeholder="TITLE"
                        aria-invalid=move || if metadata_invalid.get() { "true" } else { "false" }
                        aria-describedby=move || if metadata_invalid.get() { Some("upload-failed") } else { None }
                        on:input=move |ev| {
                            set_title.set(event_target_value(&ev));
                            set_metadata_invalid.set(false);
                            set_failed.set(String::new());
                        }
                        prop:value=title
                        class="w-full bg-black border border-white/20 p-3 text-sm"
                    />
                </div>

                <div class="space-y-1">
                    <label for="upload-description" lang="en" class="block text-[10px] text-gray-500 uppercase tracking-widest">
                        "Description (optional)"
                    </label>
                    <textarea
                        id="upload-description"
                        name="description"
                        lang="en"
                        maxlength=UPLOAD_DESCRIPTION_MAX_LEN
                        placeholder="DESCRIPTION"
                        aria-invalid=move || if metadata_invalid.get() { "true" } else { "false" }
                        aria-describedby=move || if metadata_invalid.get() { Some("upload-failed") } else { None }
                        on:input=move |ev| {
                            set_description.set(event_target_value(&ev));
                            set_metadata_invalid.set(false);
                            set_failed.set(String::new());
                        }
                        prop:value=description
                        class="w-full bg-black border border-white/20 p-3 text-sm h-24 resize-y"
                    />
                </div>

                <div class="space-y-1">
                    <label for="upload-tags" lang="en" class="block text-[10px] text-gray-500 uppercase tracking-widest">
                        "Tags (optional, comma separated)"
                    </label>
                    <input
                        id="upload-tags"
                        name="tags"
                        type="text"
                        lang="en"
                        maxlength=UPLOAD_TAGS_MAX_LEN
                        placeholder="FANTASY, SCIFI"
                        aria-invalid=move || if metadata_invalid.get() { "true" } else { "false" }
                        aria-describedby=move || if metadata_invalid.get() { Some("upload-failed") } else { None }
                        on:input=move |ev| {
                            set_tags.set(event_target_value(&ev));
                            set_metadata_invalid.set(false);
                            set_failed.set(String::new());
                        }
                        prop:value=tags
                        class="w-full bg-black border border-white/20 p-3 text-sm"
                    />
                </div>

                // ARIA boolean は "true"/"false" の文字列トークンを要求するため、
                // 通報・投票・ログインと同じ形式で明示する（属性の有無ではない）。
                <button data-testid="upload-submit" on:click=sign_and_upload disabled=move || file.get().is_none() || loading.get()
                    aria-busy=move || if loading.get() { "true" } else { "false" }
                    lang=move || error_lang(if loading.get() { "処理中..." } else { "Sign & Submit to Evidence Ledger" })
                    class="w-full py-4 bg-white text-black font-bold uppercase tracking-widest hover:bg-gray-200 transition-colors disabled:opacity-50">
                    {move || if loading.get() { "処理中..." } else { "Sign & Submit to Evidence Ledger" }}
                </button>
                <Show when=move || !status.get().is_empty() fallback=|| ()>
                    <div data-testid="upload-status" role="status" aria-live="polite" lang=move || error_lang(&status.get()) class="p-4 bg-white/5 border border-white/20 text-xs">
                        <span class="text-gray-500 mr-2">"[STATUS]"</span> {move || status.get()}
                    </div>
                </Show>
                <Show when=move || !failed.get().is_empty() fallback=|| ()>
                    <div id="upload-failed" data-testid="upload-failed" role="alert" lang=move || error_lang(&failed.get()) class="p-4 bg-white/5 border border-red-500/40 text-xs">
                        <span class="text-gray-500 mr-2">"[FAILED]"</span> {move || failed.get()}
                    </div>
                </Show>
            </div>
        </div>
    }
}
