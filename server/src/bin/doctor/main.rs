//! 設定検証 CLI。本番起動前に設定を診断する（R5-06 / R4-01 の事前検証）。
//! 既定は警告のみ。`--strict` を付けたときのみ問題があれば終了コード 1 とする。
//! 秘密情報の値は一切出力しない。

mod checks;
mod cli;

#[cfg(test)]
mod tests;

use checks::check_all_with;
use cli::{ParseOutcome, parse_args_from, print_help, should_fail};

fn env(name: &str) -> Result<String, std::env::VarError> {
    std::env::var(name)
}

/// 本番用の薄いラッパー。実環境の読み取りはここだけに閉じ込める。
fn check_all() -> Vec<(&'static str, Vec<String>)> {
    check_all_with(env)
}

#[tokio::main]
async fn main() {
    let strict = match parse_args_from(std::env::args()) {
        ParseOutcome::Run { strict } => strict,
        ParseOutcome::Help => {
            print_help();
            return;
        }
        ParseOutcome::UnknownArgument(other) => {
            eprintln!("unknown argument: {other}");
            print_help();
            std::process::exit(1);
        }
        ParseOutcome::TooManyArguments => {
            eprintln!("too many arguments");
            print_help();
            std::process::exit(1);
        }
    };

    let mut results = check_all();

    // FK 孤立行は起動時 fail-closed と同じ判定（server::foreign_key_doctor_warnings）
    // で production カテゴリへ警告としてマージする。results.push を増やさず check23 を維持。
    // 本番相当のみ警告し、開発（mock 有効）は起動時と同じく warn のみ（ここでは加えない）。
    let fk_warnings = server::foreign_key_doctor_warnings().await;
    if let Some((_, errors)) = results.iter_mut().find(|(name, _)| *name == "production") {
        errors.extend(fk_warnings);
    }

    let mut problems = 0usize;
    for (name, errors) in &results {
        if errors.is_empty() {
            println!("OK   {name}");
        } else {
            problems += errors.len();
            for error in errors {
                eprintln!("WARN {name}: {error}");
            }
        }
    }
    println!(
        "doctor: {} check(s), {} problem(s)",
        results.len(),
        problems
    );
    if should_fail(strict, problems) {
        std::process::exit(1);
    }
}
