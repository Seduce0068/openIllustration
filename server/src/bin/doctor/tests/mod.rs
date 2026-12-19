use crate::checks::{
    AGE_POLICY_UNSATISFIED_WARNING, BACKUP_ALERT_CMD_WARNING, BACKUP_OFFSITE_EXECUTABLE_WARNING,
    BACKUP_OFFSITE_PAIR_WARNING, BACKUP_RECIPIENT_UNSET_WARNING, TZ_REGION_MISMATCH_WARNING,
    TZ_UNSET_WARNING, check_all_with,
};
use crate::cli::{ParseOutcome, parse_args_from, should_fail};
use server::{
    MODERATION_OPERATORS_NON_UTF8_WARNING, policy_utc_offset_hours,
    production_audit_expect_root_error,
};

mod core_tests;
mod oidc_and_security_tests;
mod policy_and_backup_tests;

use oidc_and_security_tests::oidc_complete_pairs;

// --- テストヘルパ ------------------------------------------------------

/// プログラム名を含む引数ベクタを組み立てる（`std::env::args()` 相当）。
fn argv(args: &[&str]) -> Vec<String> {
    std::iter::once("doctor")
        .chain(args.iter().copied())
        .map(String::from)
        .collect()
}

/// (名前, 値) の組から環境変数ルックアップを生成する。
fn lookup_from<'a>(
    pairs: &'a [(&'a str, &'a str)],
) -> impl Fn(&str) -> Result<String, std::env::VarError> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_string())
            .ok_or(std::env::VarError::NotPresent)
    }
}

/// 指定カテゴリの問題リストを返す（カテゴリ欠落はテスト失敗扱い）。
fn errors_for<'a>(results: &'a [(&'static str, Vec<String>)], name: &str) -> &'a [String] {
    results
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, errors)| errors.as_slice())
        .unwrap_or_else(|| panic!("missing check category: {name}"))
}

fn problem_count(results: &[(&'static str, Vec<String>)]) -> usize {
    results.iter().map(|(_, errors)| errors.len()).sum()
}
