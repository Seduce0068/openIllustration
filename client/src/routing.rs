use std::cell::Cell;
use wasm_bindgen::prelude::*;

/// 履歴更新の種別。ユーザーのタブ切替だけ `pushState` を使う。
#[derive(Clone, Copy)]
pub(crate) enum NavigateMode {
    Push,
    Replace,
}

/// 履歴 API の更新失敗時に 1 回だけ出す固定文言。
/// URL・ペイロード・失敗した `JsValue` の中身は一切含めない。
pub(crate) const HISTORY_UPDATE_WARNING: &str = "履歴の更新に失敗しました。";

thread_local! {
    /// 履歴更新失敗の警告をページ寿命で 1 回だけ出すためのフラグ。
    static HISTORY_WARNED: Cell<bool> = const { Cell::new(false) };
}

/// 履歴更新失敗を固定文言で 1 回だけ警告する（詳細はエコーしない）。
pub(crate) fn warn_history_update_once() {
    HISTORY_WARNED.with(|warned| {
        if warned.replace(true) {
            return;
        }
        // 履歴更新失敗は E2E のオラクル（economy.spec.ts）で警告を検証しているため、
        // リリースビルドでも固定文言の警告のみを出す（値・URL・JsValue はエコーしない）。
        #[cfg(target_arch = "wasm32")]
        web_sys::console::warn_1(&JsValue::from_str(HISTORY_UPDATE_WARNING));
        #[cfg(not(target_arch = "wasm32"))]
        let _ = HISTORY_UPDATE_WARNING;
    });
}

/// hash から view トークンだけを取り出す。カード詳細ディープリンクは
/// `?cid=...#dashboard` のような形を許容するため、`?` 以降はクエリとして扱う。
pub(crate) fn hash_view_token(hash: &str) -> &str {
    let body = hash.strip_prefix('#').unwrap_or(hash);
    body.split('?').next().unwrap_or(body)
}

/// `#` 付き hash から許可された view を取り出す。許可リスト外は dashboard 固定。
/// `login` は認証画面であってナビの view ではないため、ここでは dashboard へ
/// 正規化する（ログアウト後の直接リンクも認証画面から始まる）。
pub(crate) fn view_from_hash(hash: &str) -> &'static str {
    match hash_view_token(hash) {
        "upload" => "upload",
        "moderation" => "moderation",
        "ledger" => "ledger",
        _ => "dashboard",
    }
}

/// popstate で view 同期の対象にしてよい hash かどうか。
/// TOC の `#slug` 等はナビの view ではないため早期 return の判定に使う。
/// `history.state` マーカーは使わず、hash の許可リストだけを根拠にする。
pub(crate) fn is_known_view_hash(hash: &str) -> bool {
    matches!(
        hash_view_token(hash),
        "dashboard" | "upload" | "moderation" | "ledger" | "login"
    )
}

/// ログアウト API の失敗時に dedicated role=alert で出す固定文言。
/// 画面遷移は現行契約どおり即座にログインへ戻す（失敗で戻さないことはしない）。
/// 失敗後はログイン画面へ戻るため、再試行ではなく再ログインを案内する。
pub(crate) const LOGOUT_FAILED_MESSAGE: &str =
    "ログアウト処理が完了しませんでした。再度ログインしてください。";

/// 指定 view とクエリで履歴を更新する。通常の `navigate` と、
/// 投票キュー／カードからのディープリンクで同じ契約を共有する。
/// 生 URL や失敗内容は返さず、成否だけを呼び出し側へ渡す。
pub(crate) fn write_view_history(next: &str, query: &str, mode: NavigateMode) -> Result<(), ()> {
    let window = web_sys::window().ok_or(())?;
    let pathname = window.location().pathname().map_err(|_| ())?;
    let url = format!("{pathname}{query}#{next}");
    let history = window.history().map_err(|_| ())?;
    match mode {
        NavigateMode::Push => history
            .push_state_with_url(&JsValue::NULL, "", Some(&url))
            .map_err(|_| ()),
        NavigateMode::Replace => history
            .replace_state_with_url(&JsValue::NULL, "", Some(&url))
            .map_err(|_| ()),
    }
}
