use crate::*;

/// `TZ` を `common::env::read_env` で読む単一情報源。
///
/// 未設定・非 UTF-8 はともに `None` を返し、既存どおり UTC の日付へフォールバックする。
/// 非 UTF-8 の生バイトは保持せず、doctor が `classify(lookup("TZ"))` の
/// `EnvValue::NonUtf8` を固定文言の警告へ変換する（判定は本関数の `None` と一致）。
/// `run()` の年齢境界判定と `validate_age` はこの関数経由で同じ判定を共有する。
pub fn configured_tz() -> Option<String> {
    match common::env::read_env("TZ") {
        common::env::EnvValue::Utf8(value) => Some(value),
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => None,
    }
}

/// `TZ` から実効 UTC オフセット（時間）を求める単一情報源。
///
/// 外部依存（chrono-tz）を追加せず、`Asia/Tokyo`（前後の空白は除去・大小文字無視）と
/// `Etc/GMT±N` のみを受理する。POSIX の `Etc/GMT` は符号が直観と逆で、
/// `Etc/GMT-9` が UTC+9（JST）を表す。数値は parse 後に符号を反転し、
/// `chrono::FixedOffset` が構築できない範囲（絶対値 24 時間以上）や未対応名は `None`。
/// `run()` の年齢境界判定と doctor の設定診断が同じ関数を共有する。
pub fn policy_utc_offset_hours(tz: Option<&str>) -> Option<i32> {
    let tz = tz?.trim();
    if tz.eq_ignore_ascii_case("Asia/Tokyo") {
        // 日本に夏時間はなくオフセットが変化しないため固定値 +9 として扱う。
        return Some(9);
    }
    let hours = tz.strip_prefix("Etc/GMT")?.parse::<i32>().ok()?;
    // POSIX 規約: Etc/GMT-N = UTC+N, Etc/GMT+N = UTC-N。
    let offset = hours.checked_neg()?;
    // 範囲外（Etc/GMT±25 等）は FixedOffset が構築できないため None とする。
    offset
        .checked_mul(3600)
        .and_then(chrono::FixedOffset::east_opt)?;
    Some(offset)
}

/// `TZ` が固定オフセット形式のときに使うオフセットを `FixedOffset` へ変換する。
///
/// 判定は `policy_utc_offset_hours` に一本化し、ここは変換だけを行う。
pub fn policy_fixed_offset(tz: Option<&str>) -> Option<chrono::FixedOffset> {
    let hours = policy_utc_offset_hours(tz)?;
    // 共有関数が east_opt で範囲検証済みのため必ず Some。
    chrono::FixedOffset::east_opt(hours * 3600)
}

/// 年齢判定の基準日（ローカル TZ での「今日」）を求める純粋関数。
///
/// TZ オフセットの判定は `policy_utc_offset_hours` に一本化し、doctor も同じ関数を共有する。
/// 既知の固定オフセットが解決できない場合は現在どおり UTC の日付を返す
/// （未対応 TZ で年齢境界を意図せず早めない fail-safe な既定）。
pub fn today_for_policy(now: chrono::DateTime<chrono::Utc>, tz: Option<&str>) -> chrono::NaiveDate {
    match policy_fixed_offset(tz) {
        Some(offset) => now.with_timezone(&offset).date_naive(),
        None => now.date_naive(),
    }
}

pub(crate) fn age_validation_error_to_app_error(e: common::age::AgeValidationError) -> AppError {
    match e {
        common::age::AgeValidationError::UnderAge {
            country,
            age,
            threshold,
        } => AppError::Forbidden(format!(
            "Age verification failed for {country}: age {age}, required {threshold}"
        )),
        common::age::AgeValidationError::InvalidBirthDate(msg) => {
            AppError::BadRequest(format!("Invalid birth_date: {msg}"))
        }
        common::age::AgeValidationError::ConfigurationRequired => AppError::Forbidden(
            "Age policy requires explicit operator configuration".to_string(),
        ),
        common::age::AgeValidationError::TrustedAttributeRequired => AppError::Forbidden(
            "Trusted age attribute verification is required by policy, but no verified attribute input is available"
                .to_string(),
        ),
    }
}

/// 設定由来の年齢ゲート（require_explicit_configuration / enforcement_mode）だけを判定する。
///
/// OIDC の callback / refresh は実際の生年月日を保持しないため、ここでは
/// `is_age_allowed_with_policy` を「有効な大人の生年月日」で呼び出して設定エラー
/// のみを取り出し、年齢数値の判定は `/auth/verify` の `validate_age` に委ねる。
/// `is_age_allowed_with_policy` は設定チェックを最初に行うため、設定エラーの
/// 検出は生年月日の内容に依存しない。すべてのセッション発行経路がこの
/// 共通ゲートを通ることで、fail-closed 設定のバイパスを防ぐ。
pub(crate) fn ensure_age_policy_configured(
    policy: &common::age::AgePolicy,
) -> Result<(), AppError> {
    const CONFIG_PROBE_BIRTH_DATE: &str = "1900-01-01";
    const CONFIG_PROBE_TODAY: chrono::NaiveDate =
        chrono::NaiveDate::from_ymd_opt(2000, 1, 1).expect("valid probe date");

    match common::age::is_age_allowed_with_policy(
        policy,
        CONFIG_PROBE_BIRTH_DATE,
        "JP",
        CONFIG_PROBE_TODAY,
    ) {
        Err(
            e @ (common::age::AgeValidationError::ConfigurationRequired
            | common::age::AgeValidationError::TrustedAttributeRequired),
        ) => Err(age_validation_error_to_app_error(e)),
        // Ok / UnderAge / InvalidBirthDate: 設定ゲートは通過している。
        _ => Ok(()),
    }
}

/// 基準時刻と TZ を明示した年齢検証（テストと `validate_age` の共通実装）。
pub(crate) fn validate_age_at(
    policy: &common::age::AgePolicy,
    birth_date: &str,
    country_code: &str,
    now: chrono::DateTime<chrono::Utc>,
    tz: Option<&str>,
) -> Result<(), AppError> {
    let today = today_for_policy(now, tz);
    common::age::is_age_allowed_with_policy(policy, birth_date, country_code, today)
        .map_err(age_validation_error_to_app_error)
}

pub fn validate_age(
    policy: &common::age::AgePolicy,
    birth_date: &str,
    country_code: &str,
) -> Result<(), AppError> {
    let tz = configured_tz();
    validate_age_at(
        policy,
        birth_date,
        country_code,
        chrono::Utc::now(),
        tz.as_deref(),
    )
}

/// INT-02: JPEG XL / Markdown のみ許可
pub fn validate_upload_content_type(content_type: Option<&str>) -> Result<&'static str, AppError> {
    let media_type = content_type
        .and_then(|value| value.split(';').next())
        .unwrap_or("")
        .trim();
    if media_type.eq_ignore_ascii_case("image/jxl") {
        return Ok("Illustration");
    }
    if media_type.eq_ignore_ascii_case("text/markdown") {
        return Ok("Novel");
    }
    Err(AppError::BadRequest(
        "Unsupported content type; use image/jxl or text/markdown".to_string(),
    ))
}

/// Checks that uploaded bytes match the allowed JPEG XL or UTF-8 Markdown format.
pub fn validate_upload_content(content_kind: &str, data: &[u8]) -> Result<(), AppError> {
    match content_kind {
        "Illustration"
            if data.starts_with(&[0xFF, 0x0A]) || data.starts_with(b"\0\0\0\x0CJXL \r\n\x87\n") =>
        {
            Ok(())
        }
        "Illustration" => Err(AppError::BadRequest(
            "Invalid JPEG XL codestream signature".to_string(),
        )),
        "Novel" if std::str::from_utf8(data).is_ok() => Ok(()),
        "Novel" => Err(AppError::BadRequest(
            "Markdown content must be UTF-8".to_string(),
        )),
        _ => Err(AppError::BadRequest("Unsupported content kind".to_string())),
    }
}

/// 任意メタデータの上限。文字数ではなく UTF-8 バイト数で検査する。
pub const MAX_CONTENT_TITLE_BYTES: usize = 200;
pub const MAX_CONTENT_DESCRIPTION_BYTES: usize = 2000;
pub const MAX_CONTENT_TAGS: usize = 10;
pub const MAX_CONTENT_TAG_BYTES: usize = 50;

/// カンマ区切りの `tags` フィールドを分割する。空要素は捨て、前後の空白を除去する。
/// クライアントが空文字を送った場合は空ベクトルになる。
pub fn parse_tags_field(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// title / description / tags の長さ・個数を検証する。超過は 400。
pub fn validate_content_metadata(
    title: &str,
    description: &str,
    tags: &[String],
) -> Result<(), AppError> {
    if title.len() > MAX_CONTENT_TITLE_BYTES {
        return Err(AppError::BadRequest(format!(
            "title must not exceed {MAX_CONTENT_TITLE_BYTES} bytes"
        )));
    }
    if description.len() > MAX_CONTENT_DESCRIPTION_BYTES {
        return Err(AppError::BadRequest(format!(
            "description must not exceed {MAX_CONTENT_DESCRIPTION_BYTES} bytes"
        )));
    }
    if tags.len() > MAX_CONTENT_TAGS {
        return Err(AppError::BadRequest(format!(
            "tags must not contain more than {MAX_CONTENT_TAGS} items"
        )));
    }
    if tags.iter().any(|tag| tag.len() > MAX_CONTENT_TAG_BYTES) {
        return Err(AppError::BadRequest(format!(
            "each tag must not exceed {MAX_CONTENT_TAG_BYTES} bytes"
        )));
    }
    Ok(())
}
