use crate::config::API_BASE;
use crate::models::VerifyResponse;
use gloo_net::http::{Request, RequestBuilder, Response};
use leptos::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::Waker;
use wasm_bindgen::prelude::*;
use web_sys::RequestCredentials;

// ---- 共有トークンと refresh の単一フライト ----
//
// wasm は単一スレッドなので、モジュール級状態は thread_local + Rc<RefCell> で足りる。
// App が生成した JWT signal をここへ登録し、api_fetch は試行ごとに現在値を読む。

thread_local! {
    /// App が登録する共有 JWT signal。未登録なら api_fetch は空文字を送る。
    static SHARED_TOKEN: RefCell<Option<ReadSignal<Option<String>>>> = const { RefCell::new(None) };
    /// App が登録する JWT 書き込み側。refresh 成功とログイン成功で同じ値を set する。
    static SHARED_TOKEN_WRITE: RefCell<Option<WriteSignal<Option<String>>>> = const { RefCell::new(None) };
    /// App が登録する現在の user_hash signal。refresh 応答の user_hash と突き合わせ、
    /// 別ユーザー Cookie の JWT を採用しないための照合元にする。
    static SHARED_USER_HASH: RefCell<Option<ReadSignal<Option<String>>>> = const { RefCell::new(None) };
    /// refresh 成功で得た新 JWT。App の token signal を更新すると一覧フェッチ Effect
    /// が再加熱されビューが再マウントされるため、api_fetch 専用に別スロットで保持する。
    pub(crate) static REFRESHED_JWT: RefCell<Option<String>> = const { RefCell::new(None) };
    /// logout/login でインクリメントする epoch。in-flight の refresh が古いセッションの
    /// JWT を書き戻すのを防ぐ（claim 時に捕捉した値と完了時に照合する）。
    static REFRESH_EPOCH: Cell<u64> = const { Cell::new(0) };
    /// 401 を拾った最初の呼び出しだけが refresh を開始するための完了スロット。
    static REFRESH_SLOT: Rc<RefCell<RefreshSlot>> = Rc::new(RefCell::new(RefreshSlot::new()));
}

/// App の JWT signal を共有状態へ登録する（マウント前に一度だけ呼ぶ）。
pub(crate) fn register_shared_token(
    read: ReadSignal<Option<String>>,
    write: WriteSignal<Option<String>>,
) {
    SHARED_TOKEN.with(|slot| *slot.borrow_mut() = Some(read));
    SHARED_TOKEN_WRITE.with(|slot| *slot.borrow_mut() = Some(write));
}

/// App の user_hash signal を共有状態へ登録する（マウント前に一度だけ呼ぶ）。
pub(crate) fn register_user_hash(read: ReadSignal<Option<String>>) {
    SHARED_USER_HASH.with(|slot| *slot.borrow_mut() = Some(read));
}

/// 現在ログイン中の user_hash を共有 signal から読む。signal の borrow をまたいで
/// 副作用を呼ばないよう、先に値を取り出してから返す（current_jwt と同じ契約）。
pub(crate) fn current_user_hash() -> Option<String> {
    SHARED_USER_HASH.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|signal| signal.get_untracked())
    })
}

/// 現在の refresh epoch を読む。
pub(crate) fn current_refresh_epoch() -> u64 {
    REFRESH_EPOCH.with(|epoch| epoch.get())
}

/// logout/login で epoch を進め、進行中の refresh を無効化する。
pub(crate) fn bump_refresh_epoch() {
    REFRESH_EPOCH.with(|epoch| epoch.set(epoch.get().wrapping_add(1)));
}

/// 現在の JWT を共有 signal から読む。signal の borrow をまたいで副作用を呼ばないよう
/// 先に値を取り出してから返す。
pub(crate) fn current_jwt() -> Option<String> {
    if let Some(jwt) = REFRESHED_JWT.with(|slot| slot.borrow().clone()) {
        return Some(jwt);
    }
    SHARED_TOKEN.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|signal| signal.get_untracked())
    })
}

/// refresh 成功で得た JWT を api_fetch 専用スロットへ保持する。
/// App の signal は更新しない（Effect 再加熱による再マウントを避けるため）。
pub(crate) fn set_refreshed_jwt(jwt: String) {
    REFRESHED_JWT.with(|slot| *slot.borrow_mut() = Some(jwt));
}

/// ログイン／ログアウト時に api_fetch 専用スロットをクリアする。
pub(crate) fn clear_refreshed_jwt() {
    REFRESHED_JWT.with(|slot| *slot.borrow_mut() = None);
}

/// 共有 signal へ JWT を書き込む。handle_login_success と refresh 成功の両方が
/// 同じこの関数（＝同じ signal）を通る。
pub(crate) fn set_shared_jwt(jwt: Option<String>) {
    SHARED_TOKEN_WRITE.with(|slot| {
        if let Some(signal) = *slot.borrow() {
            signal.set(jwt);
        }
    });
}

/// 起動時セッション復元のオプトイン・マーカー。
/// ログイン成功時に sessionStorage へ書き、ログアウト時に削除する。
/// E2E の /auth/refresh モック（常に 200）が未認証スモークで誤復元しないよう、
/// 実際にログイン済みだったセッションだけがリロード時に refresh を試す。
pub(crate) const SESSION_RESTORE_KEY: &str = "oi_session_restore";

pub(crate) fn mark_session_active() {
    if let Some(storage) = web_sys::window().and_then(|w| w.session_storage().ok().flatten()) {
        let _ = storage.set_item(SESSION_RESTORE_KEY, "1");
    }
}

pub(crate) fn clear_session_active() {
    if let Some(storage) = web_sys::window().and_then(|w| w.session_storage().ok().flatten()) {
        let _ = storage.remove_item(SESSION_RESTORE_KEY);
    }
}

pub(crate) fn session_restore_pending() -> bool {
    web_sys::window()
        .and_then(|w| w.session_storage().ok().flatten())
        .and_then(|storage| storage.get_item(SESSION_RESTORE_KEY).ok().flatten())
        .is_some()
}

/// refresh の完了結果。待機者は `Token` の新 JWT を使って再送し、`Failed` なら
/// 自分の 401 レスポンスをそのまま呼び出し元へ返す。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefreshOutcome {
    Token(String),
    Failed,
}

/// 単一フライトの状態。`in_flight` の間は後続の 401 を待機させ、完了結果を
/// すべての待機者へ同じ値で渡す。`epoch` は claim 時に捕捉した refresh epoch で、
/// logout/login が挟まった場合は完了時の JWT 書き戻しを拒否する。
#[derive(Default)]
pub(crate) struct RefreshSlot {
    pub(crate) in_flight: bool,
    result: Option<RefreshOutcome>,
    pub(crate) waiters: Vec<Waker>,
    epoch: u64,
}

impl RefreshSlot {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// フライトを開始できれば `true`（リーダー）。既に進行中なら `false`（待機者）。
    /// 新しいフライトでは前回の完了結果を必ずクリアし、現在の epoch を捕捉する。
    pub(crate) fn claim(&mut self) -> bool {
        if self.in_flight {
            return false;
        }
        self.in_flight = true;
        self.result = None;
        self.epoch = current_refresh_epoch();
        true
    }

    /// 完了を記録し、待機中のタスクをすべて起こす。
    /// epoch が一致するときだけ JWT を書き戻す。logout/login が挟まって
    /// 不一致なら古い JWT は書き戻さず、待機者へ `Failed` を配る。
    pub(crate) fn complete(&mut self, outcome: RefreshOutcome) -> RefreshOutcome {
        let outcome = if self.epoch == current_refresh_epoch() {
            if let RefreshOutcome::Token(token) = &outcome {
                set_refreshed_jwt(token.clone());
            }
            outcome
        } else {
            RefreshOutcome::Failed
        };
        self.result = Some(outcome.clone());
        self.in_flight = false;
        let waiters = std::mem::take(&mut self.waiters);
        for waker in waiters {
            waker.wake();
        }
        outcome
    }

    /// 完了済みなら結果を返す。
    pub(crate) fn outcome(&self) -> Option<RefreshOutcome> {
        self.result.clone()
    }

    /// 未完了の間は Waker を登録する。同じタスクの二重登録は避ける。
    pub(crate) fn register_waker(&mut self, waker: &Waker) {
        if !self.waiters.iter().any(|known| known.will_wake(waker)) {
            self.waiters.push(waker.clone());
        }
    }
}

/// フライト完了を待つ Future。`spawn_local` から使うため Send は要求されない。
pub(crate) struct RefreshWaiter {
    slot: Rc<RefCell<RefreshSlot>>,
}

impl std::future::Future for RefreshWaiter {
    type Output = RefreshOutcome;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let mut slot = self.slot.borrow_mut();
        if let Some(outcome) = slot.outcome() {
            return std::task::Poll::Ready(outcome);
        }
        slot.register_waker(cx.waker());
        std::task::Poll::Pending
    }
}

/// `/auth/refresh` へ Cookie 付きで POST する。Authorization ヘッダもボディも送らない。
/// VerifyResponse の `user_hash` も返し、呼び出し側で現在のログインユーザーと照合する。
pub(crate) async fn perform_refresh() -> (RefreshOutcome, Option<String>) {
    let request = Request::post(&format!("{API_BASE}/auth/refresh"))
        .credentials(RequestCredentials::Include)
        .build();
    let Ok(request) = request else {
        return (RefreshOutcome::Failed, None);
    };
    // 通信路上のハングもタイムアウトで Failed に落とす（起動時復元/単一フライト共通）。
    let Ok(response) = fetch_with_timeout(request).await else {
        return (RefreshOutcome::Failed, None);
    };
    if !response.ok() {
        return (RefreshOutcome::Failed, None);
    }
    match response.json::<VerifyResponse>().await {
        Ok(data) => {
            let user_hash = data.user_hash;
            let outcome = if data.authorized {
                match data.token {
                    Some(token) if !token.is_empty() => RefreshOutcome::Token(token),
                    _ => RefreshOutcome::Failed,
                }
            } else {
                RefreshOutcome::Failed
            };
            (outcome, user_hash)
        }
        Err(_) => (RefreshOutcome::Failed, None),
    }
}

/// 401 を受けた呼び出しを単一フライトへ参加させる。
/// 最初の 1 つだけが `/auth/refresh` を叩き、他は完了を待って同じ新 JWT を使う。
pub(crate) async fn join_refresh() -> RefreshOutcome {
    let slot = REFRESH_SLOT.with(Rc::clone);
    if !slot.borrow_mut().claim() {
        return RefreshWaiter { slot }.await;
    }

    let (outcome, refresh_user_hash) = perform_refresh().await;
    // 別ユーザー Cookie の JWT を採用しない。VerifyResponse の user_hash が
    // 現在の user_hash signal と一致しなければ Failed に落とす（fail-closed）。
    let outcome = match (outcome, refresh_user_hash) {
        (RefreshOutcome::Token(token), Some(hash))
            if current_user_hash().as_deref() == Some(hash.as_str()) =>
        {
            RefreshOutcome::Token(token)
        }
        _ => RefreshOutcome::Failed,
    };
    // complete が claim 時の epoch を検証し、不一致なら JWT を書き戻さず
    // 待機者へ Failed を配る。待機者を起こす前に結果を確定させる。
    let outcome = slot.borrow_mut().complete(outcome);
    if outcome == RefreshOutcome::Failed {
        // 失効済み JWT を送り続けないよう REFRESHED_JWT をクリアする。
        // 元の 401 は api_fetch_loop 側でそのまま呼び出し側へ返す契約は維持。
        clear_refreshed_jwt();
    }
    // refresh 失敗時はここで画面遷移しない。各ビューの既存固定文言
    // （「再ログインが必要です」等）で復帰を案内する。画面遷移はユーザーが
    // LOG OUT を押したとき（handle_logout）だけ行う。
    outcome
}

/// クライアント側の通信タイムアウト（ミリ秒）。サーバ側 TimeoutLayer はサーバ内部の
/// 処理時間のみを制限するため、ネットワーク途上の応答停滞はここで遮断する。
pub(crate) const CLIENT_FETCH_TIMEOUT_MS: i32 = 30_000;

/// 指定ミリ秒後に解決するタイマー future（JsFuture 経由、外部 timer crate 不使用）。
pub(crate) fn fetch_timeout_future() -> (wasm_bindgen_futures::JsFuture, Option<i32>) {
    let mut handle: Option<i32> = None;
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(window) = web_sys::window() {
            let callback = Closure::<dyn FnMut()>::new(move || {
                let _ = resolve.call0(&wasm_bindgen::JsValue::NULL);
            });
            handle = window
                .set_timeout_with_callback_and_timeout_and_arguments_0(
                    callback.as_ref().unchecked_ref(),
                    CLIENT_FETCH_TIMEOUT_MS,
                )
                .ok();
            callback.into_js_value();
        }
    });
    (wasm_bindgen_futures::JsFuture::from(promise), handle)
}

/// fetch をタイムアウトで遮断する。タイムアウト時は Err を返し、
/// 呼び出し側の BusyGuard を確実に解除する（通信停滞で永続 busy にならない）。
pub(crate) async fn fetch_with_timeout(request: Request) -> Result<Response, gloo_net::Error> {
    use futures::future::{Either, select};
    let send = Box::pin(request.send());
    let (timeout_future, timeout_handle) = fetch_timeout_future();
    let timeout = Box::pin(timeout_future);
    let result = match select(send, timeout).await {
        Either::Left((result, _)) => result,
        Either::Right((_, send)) => {
            drop(send);
            // タイムアウトは固定のネットワークエラーとして扱う（生エラー非露出）。
            Err(gloo_net::Error::JsError(gloo_utils::errors::JsError::from(
                js_sys::Error::new("network timeout"),
            )))
        }
    };
    // 応答が先に返ってもブラウザ側のタイマーは残るため、必ず解除する。
    if let (Some(window), Some(handle)) = (web_sys::window(), timeout_handle) {
        window.clear_timeout_with_handle(handle);
    }
    result
}

/// 共通の再試行ループ。`make` は試行ごとに新規 `Request` を組み立てる。
/// gloo-net 0.7 は `RequestBuilder::body/json` が `Request` を返して builder を
/// 返さないため、ボディ付き呼び出しは `api_fetch_request` 側で `Request` を渡す。
pub(crate) async fn api_fetch_loop<F>(make: F, auth: bool) -> Result<Response, gloo_net::Error>
where
    F: Fn(&str) -> Result<Request, gloo_net::Error>,
{
    let mut jwt = current_jwt().unwrap_or_default();
    let mut refreshed = false;
    loop {
        // 応答が返らない通信路上のハングを遮断し、BusyGuard の解除を保証する。
        let response = fetch_with_timeout(make(&jwt)?).await?;
        let status = response.status();
        let has_www_authenticate = response.headers().get("www-authenticate").is_some();
        if !should_refresh(status, auth, has_www_authenticate) || !allows_retry(status, refreshed) {
            return Ok(response);
        }
        match join_refresh().await {
            RefreshOutcome::Token(new_jwt) => {
                jwt = new_jwt;
                refreshed = true;
            }
            // refresh 失敗時はセッションを破棄せず、元の 401 を呼び出し側へ返して
            // 各ビューの固定文言（「再ログインが必要です」等）に委ねる。
            RefreshOutcome::Failed => return Ok(response),
        }
    }
}

/// 自動 refresh の有効フラグ（現在は有効）。
///
/// かつて全 fetch への適用で 401 固定文言ビューとの再描画競合が起きたが、
/// 単一フライト化と refresh 失敗時に元の 401 を呼び出し側へ返す契約で解消した。
/// 成功時のみ新 JWT で1回再送し、WWW-Authenticate 付き 401 は対象外。
pub(crate) const ENABLE_AUTO_REFRESH: bool = true;

/// 401 かつ `auth` のときだけ refresh を試す。403 / ネットワークエラーは対象外。
///
/// `WWW-Authenticate` が明示された 401（Basic 等）はトークン更新の対象外とし、
/// サーバーが要求した認証方式に従って呼び出し側の固定文言へ委ねる。
pub(crate) fn should_refresh(status: u16, auth: bool, has_www_authenticate: bool) -> bool {
    ENABLE_AUTO_REFRESH && status == 401 && auth && !has_www_authenticate
}

/// refresh 済みなら 2 回目の 401 でも再送しない（無限ループ防止）。
pub(crate) fn allows_retry(status: u16, refreshed: bool) -> bool {
    status == 401 && !refreshed
}

/// 認証付き API 呼び出しの共通ラッパー。
///
/// `make` は試行ごとに新規 `RequestBuilder` を返し、引数にはその時点の JWT が入る。
/// 401 + `auth` のときだけ refresh を 1 回挟み、2 回目の 401 はそのまま返す。
/// ボディを付ける必要がある呼び出しは `api_fetch_request` を使うこと。
pub async fn api_fetch<F>(make: F, auth: bool) -> Result<Response, gloo_net::Error>
where
    F: Fn(&str) -> RequestBuilder,
{
    api_fetch_loop(
        |jwt| make(jwt).credentials(RequestCredentials::Include).build(),
        auth,
    )
    .await
}

/// ボディ付き（FormData / JSON 等）の認証付き API 呼び出し向けラッパー。
///
/// gloo-net 0.7 の `RequestBuilder::body/json` は `Request` を返すため、
/// `make` は credential 指定とボディ付与を含めて毎回新規 `Request` を返す。
/// ボディはクロージャ内で作り直すので、再送時に消費済みのものを再利用しない。
pub async fn api_fetch_request<F>(make: F, auth: bool) -> Result<Response, gloo_net::Error>
where
    F: Fn(&str) -> Result<Request, gloo_net::Error>,
{
    api_fetch_loop(make, auth).await
}
