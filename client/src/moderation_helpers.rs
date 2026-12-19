use leptos::prelude::*;

/// 投票成功時の通知文言。生エラーや機微情報は含めない固定文言。
pub(crate) const VOTE_NOTICE: &str = "投票を記録しました。";

/// 投票失敗時の文言を HTTP ステータスから選ぶ固定文言集合。
/// `None` はステータスを取得できなかった場合（ネットワークエラー）。
/// サーバーが返した本文や生エラーは決して表示しない。
pub(crate) fn vote_error_message(status: Option<u16>) -> String {
    match status {
        Some(code) => format!("投票に失敗しました (HTTP {code})."),
        None => "Network error submitting vote.".to_string(),
    }
}

/// 投票一覧の取得失敗時に表示する固定文言。HTTP ステータス番号のみを埋め込み、
/// サーバーが返した本文や生エラーは決して表示しない。
pub(crate) fn reports_error_message(status: Option<u16>) -> String {
    match status {
        Some(code) => format!("投票一覧の取得に失敗しました (HTTP {code})."),
        None => "Network error loading reports.".to_string(),
    }
}

/// 投票一覧の JSON 解析失敗時に表示する固定文言。解析エラーの詳細は出さない。
pub(crate) const REPORTS_PARSE_ERROR: &str = "投票一覧の解析に失敗しました。";
/// 投票一覧が 401 のときだけ出す再ログイン案内（サーバー本文は出さない）。
pub(crate) const REPORTS_UNAUTHORIZED: &str = "再ログインが必要です。";
/// 401 のときに LOG OUT からの再ログインを案内する dedicated 文言。
pub(crate) const REPORTS_RELOGIN_HINT: &str =
    "LOG OUT からログアウトし、再度 JPKI でログインしてください。";
/// 投票一覧が 403 のときの中立文言。サーバー本文や権限詳細はエコーしない。
pub(crate) const REPORTS_FORBIDDEN: &str = "投票一覧は運用者のみ閲覧できます。";

/// 集計取得の失敗種別。生エラーやサーバー本文は保持しない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatsFailure {
    /// `/mod/stats` の JSON 解析失敗。
    Parse,
    /// `/mod/stats` のリクエスト送信失敗（ネットワークエラー）。
    Fetch,
}

/// 公開集計が 401 のときだけ表示する dedicated 固定文言。
/// 403 / 5xx / ネットワークエラーは従来どおり `stats_error_message(Fetch)` を維持する。
pub(crate) const PUBLIC_STATS_UNAUTHORIZED: &str = "再ログインが必要です。";

/// オプインの `SHOW STATS` が 403 のときに dedicated `role=status` で出す固定文言。
/// サーバー本文・権限詳細は一切エコーせず、ボタンの `aria-describedby` から参照する。
pub(crate) const MOD_STATS_FORBIDDEN_MESSAGE: &str = "集計は運用者のみ閲覧できます。";

/// 集計取得失敗時に画面へ表示する固定文言を返す純粋ヘルパー。
/// 生エラー（`reqwest::Error` / `serde_json::Error`）を引数に取らないため、
/// フィールド名・解析位置・サーバー本文などの機微情報が露出する余地がない。
/// HTTP ステータス付きのエラーは呼び出し側で従来どおり組み立てる。
pub(crate) fn stats_error_message(failure: StatsFailure) -> &'static str {
    match failure {
        StatsFailure::Parse => "集計の解析に失敗しました。",
        StatsFailure::Fetch => "集計の取得に失敗しました。",
    }
}

/// 二重送信ガードの同期判定。送信中（`busy == true`）なら新規送信を開始しない。
/// `disabled` の DOM 反映より前に届く2回目のクリックも止めるため、
/// イベントハンドラの先頭で呼ぶ。純粋関数なので単体テストで検証できる。
pub(crate) fn claim_submission(busy: bool) -> bool {
    !busy
}

/// 通報フォームの入力検証（純粋関数）。CID・理由とも空白のみならエラーを返す。
/// サーバー側の検証（CID 形式・理由 1..=2000 文字）に先立つクライアント側ガード。
pub(crate) fn validate_report_input(cid: &str, reason: &str) -> Result<(), &'static str> {
    if cid.trim().is_empty() {
        return Err("対象 CID を入力してください。");
    }
    if reason.trim().is_empty() {
        return Err("通報理由を入力してください。");
    }
    Ok(())
}

/// 通報理由のバイト上限超過時に表示する固定文言。生入力値は一切混入させない。
pub(crate) const REPORT_REASON_BYTE_ERROR: &str = "通報理由が長すぎます。上限を確認してください。";

/// 通報理由が UTF-8 バイト上限を超える場合だけ固定文言を返す純粋関数。
/// 空文字の判定は `validate_report_input` の責務（当関数は長さのみを扱う）。
pub(crate) fn report_reason_byte_error(reason: &str) -> Option<&'static str> {
    if reason.len() > common::MAX_REPORT_REASON_BYTES {
        return Some(REPORT_REASON_BYTE_ERROR);
    }
    None
}

/// input/textarea の maxlength。CID は ASCII のみ。理由は `common` の UTF-8 バイト上限に合わせる。
/// maxlength は UTF-16 コードユニット単位のためマルチバイト文字では守れず、
/// 送信前ゲート `report_reason_byte_error` が実契約を担保する。
pub(crate) const REPORT_CID_MAX_LEN: u32 = 128;
pub(crate) const REPORT_REASON_MAX_LEN: u32 = common::MAX_REPORT_REASON_BYTES as u32;

/// 送信中フラグを確実に解除する RAII ガード。
/// `spawn_local` 内の `match` を成否いずれのアームで抜けても、スコープ離脱時に `Drop` が走って
/// busy を解除し、以降の送信が止まることを防ぐ（favorite_busy と同じ方針）。
/// wasm の panic=abort では unwind しないため、panic 時の `Drop` には依存しない。
pub(crate) struct BusyGuard(pub(crate) WriteSignal<bool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// 公開集計の鮮度判定閾値（15分）。GENERATED_AT がこれより古ければ鮮度警告を出す。
/// 認証付きオプイン集計（`/mod/stats`）の状態には一切影響しない。
pub(crate) const PUBLIC_STATS_FRESHNESS_MAX_AGE_MS: f64 = 15.0 * 60.0 * 1000.0;

/// ADR-0013 P4: ミリ秒値の比較だけを担う純粋関数（ホスト側でも単体テスト可能）。
/// generated が NaN なら誤検知を避けるため false、now が NaN なら呼び出し側の
/// フォールバック値（端末時刻）が渡されることを前提とする。
pub(crate) fn is_stale_seconds(generated_ms: f64, now_ms: f64, max_age_ms: f64) -> bool {
    if generated_ms.is_nan() {
        return false;
    }
    now_ms - generated_ms > max_age_ms
}

/// ADR-0013 P4: サーバー時刻を基準に鮮度を判定する（端末時計に依存しない）。
/// server_now が欠落／不正な旧レスポンスでは既存の端末時刻方式へフォールバックする。
#[cfg(target_arch = "wasm32")]
pub(crate) fn public_stats_is_stale_with_server_now(
    generated_at: &str,
    server_now: &str,
    max_age_ms: f64,
) -> bool {
    let generated = js_sys::Date::parse(generated_at);
    let now = js_sys::Date::parse(server_now);
    let effective_now = if now.is_nan() {
        js_sys::Date::now()
    } else {
        now
    };
    is_stale_seconds(generated, effective_now, max_age_ms)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn public_stats_is_stale_with_server_now(
    generated_at: &str,
    server_now: &str,
    max_age_ms: f64,
) -> bool {
    // 非 wasm では Date::parse が使えないため、文字列一致とダミー値で契約のみ検証する。
    // 実比較は is_stale_seconds の単体テストで担保する。
    let _ = (generated_at, server_now);
    is_stale_seconds(f64::NAN, 0.0, max_age_ms)
}
