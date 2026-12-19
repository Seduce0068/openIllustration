// 監査・バックアップ系 CLI（backup_db / restore_db / sign_audit_export /
// verify_audit_export / verify_backup / verify_audit_log）の argv 契約を単一情報源へ集約する。
// 各 bin に残すのは「どのフラグを取るか」の定義だけとし、値取り・秘密値拒否・
// ハイフン値拒否・unknown argument の固定文言はここで一度だけ定義する。
/// 秘密値を argv で受け付けない契約の固定文言。値は一切含めない。
pub const DATABASE_TOKEN_NOT_ACCEPTED: &str =
    "--database-token is not accepted; set DATABASE_TOKEN in the environment instead";

/// unknown argument の固定文言（接頭辞）。引数名だけを添える。
pub const UNKNOWN_ARGUMENT_PREFIX: &str = "unknown argument: ";

/// 値取りの共通ヘルパ。オプション風トークン（`-` で始まる値）は値として受理せず、
/// 値やトークンをエコーせずに `{flag} requires a value` を返す。
/// `?Sized` を付けるのは共有ドライバが `&mut dyn Iterator` を渡すため。
pub fn take_value<'a, I>(it: &mut I, flag: &str) -> anyhow::Result<&'a str>
where
    I: Iterator<Item = &'a str> + ?Sized,
{
    match it.next() {
        Some(value) if !value.starts_with('-') => Ok(value),
        _ => Err(anyhow::anyhow!("{flag} requires a value")),
    }
}

/// `--database-token` が argv に現れたときの固定エラー。値はエコーしない。
pub fn database_token_error() -> anyhow::Error {
    anyhow::Error::msg(DATABASE_TOKEN_NOT_ACCEPTED)
}

/// 未知の引数の固定エラー。引数名以外はエコーしない。
pub fn unknown_argument(arg: &str) -> anyhow::Error {
    anyhow::Error::msg(format!("{UNKNOWN_ARGUMENT_PREFIX}{arg}"))
}

/// 所有権付き引数列を保持してから借用し、bin 側のパーサへ `&[String]` を渡す。
pub fn parse_args_from<I, T, F>(items: I, parser: F) -> anyhow::Result<T>
where
    I: IntoIterator<Item = String>,
    F: FnOnce(&[String]) -> anyhow::Result<T>,
{
    let owned: Vec<String> = items.into_iter().collect();
    parser(&owned)
}

/// argv 解釈の共通ドライバ。
///
/// `--database-token` の拒否と unknown argument の固定文言をここで担う。
/// 値取りは各 bin が [`take_value`] を呼ぶことでハイフン始まりの値拒否を共有する。
/// どのフラグを取るかは `handle_flag` を渡す各 bin 側に残す。
///
/// `handle_flag` は引数を解釈して受理したら `Ok(true)`、未知のフラグなら
/// `Ok(false)` を返す。`Err` はそのまま伝播する
/// （例: [`take_value`] の `{flag} requires a value`）。
pub fn parse_str_args_with<'a, T, F>(
    items: &'a [String],
    initial: T,
    mut handle_flag: F,
) -> anyhow::Result<T>
where
    F: FnMut(&mut T, &str, &mut dyn Iterator<Item = &'a str>) -> anyhow::Result<bool>,
{
    let mut state = initial;
    let mut it = items.iter().skip(1).map(String::as_str);
    while let Some(arg) = it.next() {
        // argv は ps 等で公開される。トークン値は受け付けず、
        // エラーにも値をエコーしない（秘密値を出力しない）。
        if arg == "--database-token" {
            return Err(database_token_error());
        }
        // Err はそのまま伝播する（例: take_value の `{flag} requires a value`）。
        if !handle_flag(&mut state, arg, &mut it)? {
            return Err(unknown_argument(arg));
        }
    }
    Ok(state)
}
