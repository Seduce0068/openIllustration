use wasm_bindgen::prelude::*;

/// `popstate` 等のイベントリスナーを `StoredValue` に保持する際の型。
/// `Closure<dyn FnMut(web_sys::Event)>` を直接書くと型が complex になるため集約する。
pub(crate) type EventClosure = Closure<dyn FnMut(web_sys::Event)>;

/// サーバーが受理する MIME を、ブラウザの判定とファイル名拡張子から決める。
/// ブラウザが `image/jxl` を認識しない環境でもアップロードできるようにする。
pub(crate) fn upload_media_type(browser_type: &str, filename: &str) -> &'static str {
    let lower = browser_type.trim().to_ascii_lowercase();
    if lower == "image/jxl" {
        return "image/jxl";
    }
    if lower == "text/markdown" || lower == "text/x-markdown" {
        return "text/markdown";
    }
    let name = filename.to_ascii_lowercase();
    if name.ends_with(".jxl") {
        "image/jxl"
    } else if name.ends_with(".md") || name.ends_with(".markdown") || name.ends_with(".txt") {
        "text/markdown"
    } else {
        // サーバーが fail-closed で拒否する値を送る（既定で受理させない）。
        ""
    }
}

/// ビルド時に注入する API オリジン。`OIL_MOCK_AUTH` と同じ `option_env!` パターンで、
/// 未設定（E2E / ローカル開発）は従来の開発既定値を使う。
pub(crate) const API_BASE_ENV: Option<&str> = option_env!("OIL_API_BASE");

/// 開発用の既定オリジン。リリース成果物では `OIL_API_BASE` へ HTTPS オリジンを明示する。
pub(crate) const DEFAULT_API_ORIGIN: &str = "http://localhost:3000";

/// API オリジン。ビルド時に `OIL_API_BASE` で上書きできる表示用の型。
///
/// 値はオリジンのみ（`<scheme>://<host>[:<port>]`）とし、パス・クエリ・
/// 認証情報・機微情報は含めない。HTTPS 配信では HTTPS オリジンを指定し、
/// mixed content を避ける。未設定時は開発用ローカルの既定値を使う。
pub(crate) struct ApiOrigin;

/// リリースビルド（`dev-console` feature なし）で平文 HTTP / localhost の指定を拒否する。
/// `OIL_API_BASE` 未設定は開発ビルドの既定値として従来どおり通す（E2E の `trunk build` は
/// feature・環境変数なしで動く）。`dev-console` 付きの開発ビルドも検証対象外とする。
#[cfg(not(feature = "dev-console"))]
const _: () = assert_release_api_origin(API_BASE_ENV);

/// オリジン判定の境界値をビルド時にも検証する（path / query / userinfo / loopback は拒否）。
#[cfg(not(feature = "dev-console"))]
const _: () = {
    assert!(is_https_non_local_origin("https://api.example.org"));
    assert!(is_https_non_local_origin("https://api.example.org:8443"));
    assert!(!is_https_non_local_origin("http://api.example.org"));
    assert!(!is_https_non_local_origin("https://api.example.org/v1"));
    assert!(!is_https_non_local_origin("https://api.example.org/?key=1"));
    assert!(!is_https_non_local_origin("https://api.example.org#top"));
    assert!(!is_https_non_local_origin("https://user@api.example.org"));
    assert!(!is_https_non_local_origin("https://127.0.0.1:8443"));
    assert!(!is_https_non_local_origin("https://[::1]:8443"));
    assert!(!is_https_non_local_origin("https://0.0.0.0"));
    assert!(!is_https_non_local_origin("https://LOCALHOST"));
    assert!(!is_https_non_local_origin("https://localhost."));
    assert!(!is_https_non_local_origin("https://2130706433"));
    assert!(!is_https_non_local_origin("https://0x7f000001"));
    assert!(!is_https_non_local_origin("https://[::]"));
};

/// 不正なオリジンが注入されたら const 評価時にビルドを失敗させる（fail-closed）。
#[cfg(not(feature = "dev-console"))]
pub(crate) const fn assert_release_api_origin(origin: Option<&str>) {
    if let Some(origin) = origin {
        assert!(
            is_https_non_local_origin(origin),
            "OIL_API_BASE must be an HTTPS origin without localhost in release builds"
        );
    }
}

/// ASCII の大小文字を無視して `needle` の出現を探す（const 対応のバイト走査）。
#[cfg(not(feature = "dev-console"))]
pub(crate) const fn contains_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let mut index = 0;
    while index + needle.len() <= haystack.len() {
        let mut matched = true;
        let mut offset = 0;
        while offset < needle.len() {
            let byte = haystack[index + offset];
            let lowered = if byte >= b'A' && byte <= b'Z' {
                byte + 32
            } else {
                byte
            };
            if lowered != needle[offset] {
                matched = false;
                break;
            }
            offset += 1;
        }
        if matched {
            return true;
        }
        index += 1;
    }
    false
}

/// `https://` で始まり、スキーム後にオリジン区切り（`/` `?` `#` `@`）がなく、
/// loopback / wildcard 宿主（`127.0.0.1` / `[::1]` / `0.0.0.0` / `localhost`）
/// を含まないことをバイト単位で判定する。
/// const 対応のため `str` の高級メソッドではなくバイト走査を使う。
#[cfg(not(feature = "dev-console"))]
pub(crate) const fn is_https_non_local_origin(origin: &str) -> bool {
    let bytes = origin.as_bytes();
    let scheme = b"https://";
    if bytes.len() < scheme.len() {
        return false;
    }
    let mut index = 0;
    while index < scheme.len() {
        if bytes[index] != scheme[index] {
            return false;
        }
        index += 1;
    }
    // オリジンのみを許可する。パス・クエリ・フラグメント・userinfo は拒否。
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'/' || byte == b'?' || byte == b'#' || byte == b'@' {
            return false;
        }
        index += 1;
    }
    // loopback / wildcard 宿主とその代替表現を大小文字無視で拒否する。
    // 整数表記 (2130706433) / 16進 (0x7f000001) / IPv6 wildcard ([::]) は
    // ブラウザや IP スタックによって loopback へ解決され得るため fail-closed で弾く。
    let forbidden: [&[u8]; 7] = [
        b"127.0.0.1",
        b"[::1]",
        b"0.0.0.0",
        b"localhost",
        b"2130706433",
        b"0x7f000001",
        b"[::]",
    ];
    let mut pattern = 0;
    while pattern < forbidden.len() {
        if contains_ascii_case_insensitive(bytes, forbidden[pattern]) {
            return false;
        }
        pattern += 1;
    }
    true
}

/// 設定値の表記ゆれを吸収するため、末尾の `/` だけを除去する。
pub(crate) fn normalize_api_origin(origin: &str) -> &str {
    origin.trim_end_matches('/')
}

/// 整形済み日時に付ける UTC 明示ラベル。書式は従来どおり変更しない。
/// 表示側はこの部分だけを `lang="ja"` の子要素として描画する。
pub(crate) const UTC_LABEL: &str = " (協定世界時)";

/// ISO 8601 文字列を表示用の日時へ整形する。
///
/// 既存依存の js-sys 経由で `Intl.DateTimeFormat` を呼び、locale は `ja-JP`、
/// timeZone は `UTC` を明示する。ホストのロケール・タイムゾーンに結果を依存させない。
/// パースできない文字列は丸めずに元の文字列へフォールバックする（情報の消失を避ける）。
pub(crate) fn format_local_datetime(iso: &str) -> String {
    let date = js_sys::Date::new(&JsValue::from_str(iso));
    if date.get_time().is_nan() {
        return iso.to_string();
    }

    let options = js_sys::Object::new();
    let set = |key: &str, value: &str| {
        let _ = js_sys::Reflect::set(&options, &JsValue::from_str(key), &JsValue::from_str(value));
    };
    set("timeZone", "UTC");
    set("year", "numeric");
    set("month", "2-digit");
    set("day", "2-digit");
    set("hour", "2-digit");
    set("minute", "2-digit");
    set("second", "2-digit");
    let _ = js_sys::Reflect::set(
        &options,
        &JsValue::from_str("hour12"),
        &JsValue::from_bool(false),
    );

    let locales = js_sys::Array::of1(&JsValue::from_str("ja-JP"));
    let formatter = js_sys::Intl::DateTimeFormat::new(&locales, &options);
    match formatter.format().call1(&JsValue::NULL, date.as_ref()) {
        // UTC 固定を維持するため、可視テキストにもタイムゾーンを明示する（誤読防止）。
        Ok(value) => format!(
            "{}{UTC_LABEL}",
            value.as_string().unwrap_or_else(|| iso.to_string())
        ),
        Err(_) => iso.to_string(),
    }
}

/// 集計カードの `GENERATED_AT` を表示用のローカル書式へ整形する。
/// wasm 以外の単体テストでは JS の `Intl` を呼べないため、元の文字列を保持する。
#[cfg(target_arch = "wasm32")]
pub(crate) fn format_stats_generated_at(iso: &str) -> String {
    format_local_datetime(iso)
}

/// 非 wasm の単体テスト向け。生 ISO をそのまま返し、属性側でエスケープする。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn format_stats_generated_at(iso: &str) -> String {
    iso.to_string()
}

impl std::fmt::Display for ApiOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let origin = API_BASE_ENV.unwrap_or(DEFAULT_API_ORIGIN);
        f.write_str(normalize_api_origin(origin))
    }
}

/// 各リクエスト URL の起点。`format!("{API_BASE}/...")` として使う。
pub(crate) const API_BASE: ApiOrigin = ApiOrigin;

/// 監視用 POST の有効/無効。ビルド時に `OIL_CLIENT_METRICS=0` を指定すると送信を止める。
/// 未設定（既定）は送信を継続する（未リリース機能の既定契約を維持するため）。
pub(crate) const CLIENT_METRICS_ENABLED: bool =
    metrics_enabled_from_env(option_env!("OIL_CLIENT_METRICS"));

/// opt-out 型ビルド時フラグの共通判定（const fn、`OIL_CLIENT_METRICS` 用）。
/// `"0"` / `"false"`（大小文字無視）を無効、未設定とその他を有効とみなす。
/// 開発用モック認証（`OIL_MOCK_AUTH`）は fail-closed が必要なため本関数を使わず
/// `mock_auth_enabled_from_env` で判定する。
pub(crate) const fn build_flag_enabled(value: Option<&str>) -> bool {
    match value {
        Some(v) => {
            let bytes = v.as_bytes();
            let zero = bytes.len() == 1 && bytes[0] == b'0';
            let false_word = match bytes.len() {
                5 => {
                    (bytes[0] == b'f' || bytes[0] == b'F')
                        && (bytes[1] == b'a' || bytes[1] == b'A')
                        && (bytes[2] == b'l' || bytes[2] == b'L')
                        && (bytes[3] == b's' || bytes[3] == b'S')
                        && (bytes[4] == b'e' || bytes[4] == b'E')
                }
                _ => false,
            };
            !zero && !false_word
        }
        None => true,
    }
}

/// ビルド時設定値から監視送信の可否を決める（純粋関数）。
pub(crate) const fn metrics_enabled_from_env(value: Option<&str>) -> bool {
    build_flag_enabled(value)
}

/// 開発用モック認証の有効/無効（fail-closed）。
/// ビルド時に `OIL_MOCK_AUTH=1` または `OIL_MOCK_AUTH=true`（大小文字無視）を明示指定した
/// 場合のみ有効とし、未設定およびその他の値はすべて無効とする。
pub(crate) const MOCK_AUTH_ENABLED: bool = mock_auth_enabled_from_env(option_env!("OIL_MOCK_AUTH"));

/// ビルド時設定値からモック認証の可否を決める（純粋関数・fail-closed）。
/// `"1"` / `"true"`（大小文字無視）のみ有効、未設定・不正値はすべて無効とする。
pub(crate) const fn mock_auth_enabled_from_env(value: Option<&str>) -> bool {
    match value {
        Some(v) => {
            let bytes = v.as_bytes();
            let one = bytes.len() == 1 && bytes[0] == b'1';
            let true_word = bytes.len() == 4
                && (bytes[0] == b't' || bytes[0] == b'T')
                && (bytes[1] == b'r' || bytes[1] == b'R')
                && (bytes[2] == b'u' || bytes[2] == b'U')
                && (bytes[3] == b'e' || bytes[3] == b'E');
            one || true_word
        }
        None => false,
    }
}

/// サーバーの本文制限と同じ 10 MiB。選択時に拒否して無駄な送信を避ける。
pub(crate) const MAX_UPLOAD_BYTES: f64 = 10.0 * 1024.0 * 1024.0;

/// 投稿フォームの maxlength は `common` の UTF-8 バイト上限から導出する。
/// HTML の maxlength は UTF-16 コードユニット単位のため、日本語等のマルチバイト文字では
/// この値だけでは上限を守れない。実契約は送信前ゲート `metadata_byte_error` が担保する。
pub(crate) const UPLOAD_TITLE_MAX_LEN: u32 = common::MAX_CONTENT_TITLE_BYTES as u32;
pub(crate) const UPLOAD_DESCRIPTION_MAX_LEN: u32 = common::MAX_CONTENT_DESCRIPTION_BYTES as u32;
/// 10 タグ × 50 B + 区切りカンマ 9 個 = 509（UTF-16 では守れない旨は上記を参照）。
pub(crate) const UPLOAD_TAGS_MAX_LEN: u32 = (common::MAX_CONTENT_TAGS
    * common::MAX_CONTENT_TAG_BYTES
    + (common::MAX_CONTENT_TAGS - 1)) as u32;

/// エクスポートの保存ファイル名。ユーザー入力を一切使わない固定値（パス注入対策）。
pub(crate) const EXPORT_FILENAME: &str = "openillustration-export.json";

/// エクスポート結果が `DataExport` として解析できない場合の固定文言。
/// 解析エラーの詳細は機微情報を含み得るため画面へ出さない。
pub(crate) const EXPORT_PARSE_ERROR: &str = "エクスポート結果の解析に失敗しました。";

/// `/content` 一覧の取得失敗時に表示する固定文言。
/// レスポンス本文や生エラーは機微情報を含み得るため画面へ出さない。
pub(crate) const CONTENT_INDEX_LOAD_ERROR: &str = "Failed to load content index.";
pub(crate) const CONTENT_INDEX_NETWORK_ERROR: &str = "Network error loading content.";
/// `/content` が 401 のときだけ出す再ログイン案内。他のエラー文言は変更しない。
pub(crate) const CONTENT_INDEX_UNAUTHORIZED: &str = "再ログインが必要です。";
/// 一覧取得失敗時に `role=status` が読み上げる文言（既存固定文言は変更しない）。
pub(crate) const DASHBOARD_LOAD_FAILED_ANNOUNCEMENT: &str = "コンテンツを取得できませんでした";
/// 429 のときだけ出す専用文言。サーバー本文・Retry-After 値はエコーしない。
pub(crate) const RETRY_LATER_MESSAGE: &str = "しばらく待って再試行してください。";
/// 各取得失敗画面で共有する「再読み込み」ボタンの固定文言。
pub(crate) const RETRY_BUTTON_LABEL: &str = "再読み込み";
/// `retry_control` の dedicated `role=status` が読み上げる操作案内固定文言。
/// 取得失敗の内容は呼び出し側の `role=alert` が告知するため、ここでは重複読み上げしない。
pub(crate) const RETRY_STATUS_MESSAGE: &str = "再読み込みできます。";

/// 本番認証が未実装であることを示す固定文言。
/// 501 レスポンスの本文は機微情報を含み得るため画面へ出さず、この文言だけを表示する。
pub(crate) const PRODUCTION_AUTH_NOT_IMPLEMENTED: &str = "本番認証は未実装です。";
/// `/auth/login` が 403 のときだけ出す IPv6 要件の専用固定文言。
/// サーバー本文・IP アドレス・User-Agent は一切エコーしない。
pub(crate) const LOGIN_IPV4_REQUIRED: &str =
    "IPv6 接続が必要です。IPv4 のみの環境では IPv6 対応回線へ切り替えてください。";

/// ログイン進捗を dedicated `role=status` で告知する固定文言（日本語）。
pub(crate) const LOGIN_PROGRESS: &str = "本人確認の通信中です。";
