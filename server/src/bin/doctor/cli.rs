pub(crate) fn print_help() {
    eprintln!(
        "Usage: doctor [--strict]\n\
         \n\
         Validates runtime configuration without exposing secret values.\n\
         By default problems are reported as warnings (exit 0).\n\
         With --strict, any problem causes exit code 1."
    );
}

/// 引数解析の結果。副作用（ヘルプ表示・exit）は含めず、main 側で実行する。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParseOutcome {
    /// チェックを実行する。`strict` が真なら問題検出時に終了コード 1。
    Run { strict: bool },
    /// ヘルプを表示して終了コード 0。
    Help,
    /// 不明引数。ヘルプを表示して終了コード 1。
    UnknownArgument(String),
    /// 引数が多すぎる。ヘルプを表示して終了コード 1。
    TooManyArguments,
}

/// 引数を解析する純粋関数。先頭要素はプログラム名として読み飛ばす。
pub(crate) fn parse_args_from<I>(items: I) -> ParseOutcome
where
    I: IntoIterator<Item = String>,
{
    let args: Vec<String> = items.into_iter().skip(1).collect();
    // ヘルプは他引数より優先する。他 CLI と同じく `--strict --help` の併用を受理するため、
    // 不明引数や引数過多の判定より先にヘルプ要求を検出する（エラー種別は従来どおり）。
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        return ParseOutcome::Help;
    }
    match args.as_slice() {
        [] => ParseOutcome::Run { strict: false },
        [arg] if arg == "--strict" => ParseOutcome::Run { strict: true },
        [other] => ParseOutcome::UnknownArgument(other.clone()),
        _ => ParseOutcome::TooManyArguments,
    }
}

/// strict モードで問題が 1 件以上なら失敗（終了コード 1）を返す純粋関数。
pub(crate) fn should_fail(strict: bool, problems: usize) -> bool {
    strict && problems > 0
}
