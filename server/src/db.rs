use libsql::{Builder, Connection};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::*;

/// 発行時の iat と旧失効閾値を DB 正本から読む（ADR-0013 P4）。
/// 他インスタンスの BAN/back-channel logout やメモリキャッシュ poison 後も、
/// DB に残った閾値を基準に iat を採番し、発行直後の 401 を防ぐ。
pub(crate) async fn issued_iat_from_db(
    db: &libsql::Connection,
    sub: &str,
    now_ts: usize,
) -> Result<(usize, Option<usize>), AppError> {
    let mut rows = db
        .query(
            "SELECT revoked_at FROM revoked_subs WHERE sub = ?",
            [sub.to_string()],
        )
        .await?;
    let old = rows
        .next()
        .await?
        .map(|row| -> Result<usize, AppError> { Ok(row.get::<i64>(0)? as usize) })
        .transpose()?;
    drop(rows);
    let iat = match old {
        Some(threshold) => std::cmp::max(now_ts, threshold.saturating_add(1)),
        None => now_ts,
    };
    Ok((iat, old))
}

/// libSQL のローカル接続は同時に 1 つの `BEGIN` しか保持できない。
///
/// ADR-0013 P4: ロック識別子は接続ポインタではなく DB ファイルの canonicalize 済みパス。
/// これにより同一 DB を別 Arc/別接続から開いた場合も同じロックを共有できる。
/// 本アプリは 1 プロセス 1 接続（Arc<Connection> を AppState で共有）を前提とする。
pub(crate) static DB_WRITE_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<std::path::PathBuf, Arc<tokio::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// 接続ポインタ → canonicalize 済み DB パスの逆引き。接続破棄時の回収に使う。
pub(crate) static DB_LOCK_PATHS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<usize, std::path::PathBuf>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// 接続が指す DB パスを `PRAGMA database_list` から取得し canonicalize する。
/// リモート DSN / in-memory でファイルパスが無い場合は固定の疑似パスへ倒す。
pub(crate) async fn db_lock_path(db: &Connection) -> Result<std::path::PathBuf, AppError> {
    let mut rows = db.query("PRAGMA database_list", ()).await?;
    let file = match rows.next().await? {
        Some(row) => row.get::<Option<String>>(2)?,
        None => None,
    };
    drop(rows);
    match file.filter(|path| !path.is_empty()) {
        Some(path) => {
            Ok(std::fs::canonicalize(&path).unwrap_or_else(|_| std::path::PathBuf::from(&path)))
        }
        // ファイルを持たない接続（in-memory / リモート）は DB パスが無いため、
        // 接続ごとの疑似パスへ倒す（別 DB を誤って直列化しない）。
        None => Ok(std::path::PathBuf::from(format!(
            ":memory:{}",
            db as *const Connection as usize
        ))),
    }
}

/// 指定接続に対応する書き込みロックを返す。
/// パスは最初の呼び出しで解決して逆引きへ登録し、以後は同一パスのロックを共有する。
/// poison 時は panic させず `AppError::Internal` として呼び出し側へ伝播する。
pub async fn write_lock(db: &Connection) -> Result<Arc<tokio::sync::Mutex<()>>, AppError> {
    let pointer = db as *const Connection as usize;
    let key = {
        let paths = DB_LOCK_PATHS
            .lock()
            .map_err(|_| AppError::Internal("write lock path table is poisoned".to_string()))?;
        paths.get(&pointer).cloned()
    };
    let key = match key {
        Some(key) => key,
        None => {
            let resolved = db_lock_path(db).await?;
            let mut paths = DB_LOCK_PATHS
                .lock()
                .map_err(|_| AppError::Internal("write lock path table is poisoned".to_string()))?;
            paths
                .entry(pointer)
                .or_insert_with(|| resolved.clone())
                .clone()
        }
    };
    let mut locks = DB_WRITE_LOCKS
        .lock()
        .map_err(|_| AppError::Internal("write lock table is poisoned".to_string()))?;
    Ok(Arc::clone(
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    ))
}

/// 接続が破棄されたときにロックテーブルのエントリを回収する。
/// 同じパスを使用中の別接続があればロックは残す（単一 Connection 前提だが安全側）。
pub fn reclaim_db_write_lock(db: &Connection) {
    let pointer = db as *const Connection as usize;
    let removed = DB_LOCK_PATHS
        .lock()
        .ok()
        .and_then(|mut paths| paths.remove(&pointer));
    let Some(path) = removed else {
        return;
    };
    let still_used = DB_LOCK_PATHS
        .lock()
        .map(|paths| paths.values().any(|candidate| candidate == &path))
        .unwrap_or(true);
    if !still_used && let Ok(mut locks) = DB_WRITE_LOCKS.lock() {
        locks.remove(&path);
    }
}

/// ロックを保持したままトランザクションを開始する（AppError を返す版）。
///
/// すべての書き込みはこの関数を通す。共有 `Connection` で `BEGIN` を保持できるのは
/// 1 つだけなので、`BEGIN` の前に `write_lock` を取得し、コミット後にガードを
/// ドロップしてロックを解放する。ガードを先に落とすと次の書き込みが
/// このトランザクションへ取り込まれるため、順序を逆転させないこと。
pub(crate) async fn begin_write_tx_sql(
    db: &Connection,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, libsql::Transaction), AppError> {
    let guard = write_lock(db).await?.lock_owned().await;
    begin_write_tx_sql_with_guard(db, guard)
        .await
        .map_err(|e| AppError::Internal(format!("Transaction start failed: {}", e)))
}

/// 取得済みの write_lock ガードを保持したまま `BEGIN` する。
/// 周期 purge では「ロック取得だけをタイムアウト付きで待ち、SQL は完了まで待つ」ために使う。
pub(crate) async fn begin_write_tx_sql_with_guard(
    db: &Connection,
    guard: tokio::sync::OwnedMutexGuard<()>,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, libsql::Transaction), libsql::Error> {
    let tx = db.transaction().await?;
    Ok((guard, tx))
}

/// purge / 自動確定の共通 write_lock 取得。
/// `Some(wait)` のときだけロック取得をタイムアウトし、ビジーなら `Ok(None)` でスキップを返す。
/// `None` は呼び出し側が上限を設けない場合（公開 API の通し実行）に限り完了まで待つ。
/// SQL 実行はこの関数の外側でタイムアウトなしで行う。
pub(crate) async fn acquire_purge_lock(
    db: &Connection,
    wait: Option<Duration>,
) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, AppError> {
    let lock = write_lock(db).await?;
    let guard = match wait {
        Some(wait) => match tokio::time::timeout(wait, lock.lock_owned()).await {
            Ok(guard) => guard,
            Err(_) => return Ok(None),
        },
        None => lock.lock_owned().await,
    };
    Ok(Some(guard))
}

/// `begin_write_tx_sql` の公開 API ラッパー。poison を含むロック取得失敗は
/// すでに `AppError::Internal` として伝播済みであり、ここでは再ラップしない。
/// ガードは戻り値に保持させ、コミット後にドロップする。
pub(crate) async fn begin_write_tx(
    db: &Connection,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, libsql::Transaction), AppError> {
    begin_write_tx_sql(db).await
}

/// 読取専用接続で `BEGIN DEFERRED` の単一スナップショットを開始する。
///
/// 本番の分離プールでは write_lock（`DB_WRITE_LOCKS`）を取得しないため、
/// 書き込みトランザクション実行中でも WAL の旧スナップショットを読める。
/// 書き込み接続を共用する構成（in-memory テスト等）では同一接続上に
/// トランザクションが 1 つしか保持できないため、従来どおり write_lock
/// 配下でのみ開始する（その場合だけ書き込み完了を待つ）。
/// ガード類はフィールド宣言順にドロップされるため、`tx` を先に宣言し、
/// ロールバック／コミット完了前に接続とロックを先に解放しない。
pub(crate) struct ReadSnapshotTx {
    tx: libsql::Transaction,
    _pool_guard: ReadDbPoolGuard,
    _write_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl ReadSnapshotTx {
    /// 読み取りのみのトランザクションを明示的に終了する。
    /// 途中のクエリが `?` で早期 return した場合は Drop が ROLLBACK する。
    pub(crate) async fn commit(self) -> Result<(), AppError> {
        self.tx
            .commit()
            .await
            .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))
    }
}

impl std::ops::Deref for ReadSnapshotTx {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

pub(crate) async fn begin_read_tx(state: &AppState) -> Result<ReadSnapshotTx, AppError> {
    let pool_guard = state.read_db.acquire().await?;
    let write_guard = if state.read_db.shares_write_connection() {
        Some(write_lock(&state.db).await?.lock_owned().await)
    } else {
        None
    };
    let tx = pool_guard
        .connection()
        .transaction_with_behavior(libsql::TransactionBehavior::Deferred)
        .await?;
    Ok(ReadSnapshotTx {
        tx,
        _pool_guard: pool_guard,
        _write_guard: write_guard,
    })
}

/// SQLite/libSQL の外部キー制約をコネクション単位で有効化する。
///
/// `PRAGMA foreign_keys` はコネクションごとの設定で、トランザクション中は変更が
/// 無効になる。そのため migration 実行前に呼び出すこと。リモート DB では
/// 接続単位で効かないため、呼び出し側で warn を出す（`run()` を参照）。
pub(crate) async fn enable_foreign_keys(db: &Connection) -> anyhow::Result<()> {
    db.execute("PRAGMA foreign_keys = ON", ())
        .await
        .map_err(|e| anyhow::anyhow!("failed to enable SQLite foreign keys: {e}"))?;
    Ok(())
}

/// 本番の読取プールが保持する接続数。書き込みは単一ライターのまま維持し、
/// 読取だけを複数接続で並行させる（WAL 下では読者が書き込みをブロックしない）。
pub const READ_POOL_SIZE: usize = 4;

/// 全接続共通の busy timeout。WAL 下でもチェックポイント等の一時競合で
/// 即 `SQLITE_BUSY` にせず、短時間の待機で吸収する。
pub const DB_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// ローカル接続へ WAL モードと busy_timeout を明示設定する。
///
/// `PRAGMA journal_mode=WAL` は DB ファイルへ永続化され、`query` で
/// 結果行を受け取る必要がある（`execute` は行を返さない）。
/// in-memory DB は WAL 化できないため `memory` のまま受理する。
/// それ以外で WAL にならなかった場合は起動を止める（fail-closed）。
/// 呼び出し側はトランザクション開始前に呼ぶこと（journal_mode は
/// トランザクション中は変更できない）。
pub(crate) async fn enable_wal_and_busy_timeout(db: &Connection) -> anyhow::Result<()> {
    db.busy_timeout(DB_BUSY_TIMEOUT)?;
    let mode = {
        let mut rows = db.query("PRAGMA journal_mode=WAL", ()).await?;
        match rows.next().await? {
            Some(row) => row.get::<String>(0)?,
            None => String::new(),
        }
    };
    if mode.eq_ignore_ascii_case("wal") || mode.eq_ignore_ascii_case("memory") {
        Ok(())
    } else {
        anyhow::bail!("failed to enable WAL journal mode (got {mode})")
    }
}

/// WAL をメイン DB ファイルへチェックポイント（TRUNCATE）する。
///
/// graceful shutdown の末尾で呼び、停止時点で `-wal` に未適用データが
/// 残らないようにする。バックアップ窓はサーバー停止後に
/// `VACUUM INTO` でスナップショットを取るため、停止時の適用漏れは
/// バックアップ内容には影響しないが、`.db` 本体だけを運ぶ運用や
/// 復元側のサイドカー拒否（`-wal`/`-shm` が残っていれば拒否）と
/// 整合させるために明示的に適用する。読者が残っていて TRUNCATE
/// できない場合は busy をエラーとして返し、呼び出し側は警告に留める。
pub(crate) async fn checkpoint_wal(db: &Connection) -> anyhow::Result<()> {
    let mut rows = db.query("PRAGMA wal_checkpoint(TRUNCATE)", ()).await?;
    match rows.next().await? {
        Some(row) => {
            let busy: i64 = row.get(0)?;
            if busy != 0 {
                anyhow::bail!("wal_checkpoint(TRUNCATE) is busy");
            }
            Ok(())
        }
        None => Ok(()),
    }
}

/// 参照先が存在しない外部キー（孤立行）を検出し、可読な文字列で返す。
///
/// 検出結果の扱い（本番 fail-closed / 開発 warn）は呼び出し側の
/// `foreign_key_startup_error` が決める。ここでは検出と文字列化だけを行う。
pub(crate) async fn find_foreign_key_violations(db: &Connection) -> anyhow::Result<Vec<String>> {
    let mut rows = db
        .query("PRAGMA foreign_key_check", ())
        .await
        .map_err(|e| anyhow::anyhow!("failed to run PRAGMA foreign_key_check: {e}"))?;
    let mut violations = Vec::new();
    while let Some(row) = rows.next().await? {
        let table: String = row.get(0)?;
        let rowid: Option<i64> = row.get(1)?;
        let parent: String = row.get(2)?;
        violations.push(format!("{table}(rowid={rowid:?}) -> {parent}"));
    }
    Ok(violations)
}

/// FK 孤立行検査の結果から、本番起動を拒否する固定文言を導く純粋関数。
///
/// `allow_mock_auth` が真（開発相当）なら常に `None` とし、起動は止めず warn のみとする。
/// 本番相当では、孤立行が1件以上あるか検査自身が失敗した場合に起動拒否文言を返す。
/// 文言に含めるのは件数と `table(rowid=...) -> parent` のみで、環境変数値や秘密値は
/// 一切含めない（`find_foreign_key_violations` が組み立てた文字列だけを利用する）。
pub fn foreign_key_startup_error(
    allow_mock_auth: bool,
    violations: &[String],
    check_failed: bool,
) -> Option<String> {
    if allow_mock_auth {
        return None;
    }
    if !violations.is_empty() {
        return Some(format!(
            "foreign key check found {} orphaned row(s); startup refused: {}",
            violations.len(),
            violations.join("; ")
        ));
    }
    if check_failed {
        return Some(
            "foreign key check could not be completed; startup refused (fail-closed)".to_string(),
        );
    }
    None
}

/// doctor CLI が `production` カテゴリへマージする FK 警告を返す。
///
/// 本番相当（`ALLOW_MOCK_AUTH` 無効）のみ設定済み DB へ `PRAGMA foreign_key_check` を
/// 実行し、上記 `foreign_key_startup_error` と同じ判定で固定文言の警告を返す。
/// リモート DB も対象（`PRAGMA foreign_keys` はコネクション設定だが、
/// `foreign_key_check` は別に動作する）。接続エラーの本文や `DATABASE_TOKEN` は
/// 一切返さず、`check_failed` フラグへ倒す。
pub async fn foreign_key_doctor_warnings() -> Vec<String> {
    let allow_mock_auth = matches!(
        common::env::bool_env_state(common::env::read_env("ALLOW_MOCK_AUTH")),
        common::env::BoolEnvState::Valid(true)
    );
    if allow_mock_auth {
        // 開発相当では起動時も warn のみなので doctor の production カテゴリへは加えない。
        return Vec::new();
    }
    let checked = match open_db_for_foreign_key_check().await {
        Ok(db) => find_foreign_key_violations(&db).await,
        Err(e) => Err(e),
    };
    let (violations, check_failed) = match checked {
        Ok(violations) => (violations, false),
        // エラー本文には設定値が混じり得るため保持せず、失敗フラグだけを渡す。
        Err(_) => (Vec::new(), true),
    };
    foreign_key_startup_error(allow_mock_auth, &violations, check_failed)
        .into_iter()
        .collect()
}

/// `DATABASE_TOKEN` が非 UTF-8 の場合の固定文言。値・生バイトはエコーしない。
/// `sign_audit_export::database_token_from_env_value` と同じ契約。
pub(crate) const DATABASE_TOKEN_INVALID: &str = "DATABASE_TOKEN must be a valid UTF-8 string";

/// `read_env` の結果から DB トークンを取り出す純粋版。
/// 未設定は空文字、非 UTF-8 は固定文言で拒否し、生バイトを保持しない。
pub fn database_token_from_env_value(value: common::env::EnvValue) -> anyhow::Result<String> {
    match value {
        common::env::EnvValue::Utf8(token) => Ok(token),
        common::env::EnvValue::Missing => Ok(String::new()),
        common::env::EnvValue::NonUtf8 => anyhow::bail!("{DATABASE_TOKEN_INVALID}"),
    }
}

/// `EnvValue` を「利用する UTF-8 値」と「非 UTF-8 の固定文言警告」へ分類する共通関数。
///
/// `run()` は `common::env::read_env`、`doctor` は `common::env::classify(lookup(..))`
/// で得た同じ `EnvValue` を渡し、未設定 / 非 UTF-8 / 有効値の扱いを共有する。
/// 警告にはキー名と理由だけを含め、値・生バイトは一切含めない。
pub fn env_value_for_use<'a>(
    name: &str,
    value: &'a common::env::EnvValue,
) -> (Option<&'a str>, Option<String>) {
    match value {
        common::env::EnvValue::Utf8(value) => (Some(value.as_str()), None),
        common::env::EnvValue::Missing => (None, None),
        common::env::EnvValue::NonUtf8 => (
            None,
            Some(format!(
                "{name} is not valid UTF-8; ignoring the value (value redacted)"
            )),
        ),
    }
}

/// doctor の FK 検査用に `run()` と同じ DSN 解決で DB を開く（接続先はエコーしない）。
pub(crate) async fn open_db_for_foreign_key_check() -> anyhow::Result<Connection> {
    let db_url = match common::env::read_env("DATABASE_URL") {
        common::env::EnvValue::Utf8(value) => value.trim().to_string(),
        // 未設定・非 UTF-8 は `file:local.db` へ黙ってフォールバックしない。
        // 検査失敗として Err を返し、呼び出し側の (Vec::new(), true) → fail-closed
        // 警告経路へ倒す（固定文言のみで設定値はエコーしない）。
        common::env::EnvValue::Missing | common::env::EnvValue::NonUtf8 => {
            anyhow::bail!("DATABASE_URL is not configured for foreign key check")
        }
    };
    // 非 UTF-8 は「未設定」とせず固定文言のエラーへ倒す。呼び出し側の
    // foreign_key_doctor_warnings が値を保持せず fail-closed 警告へ変換する。
    let db_token = database_token_from_env_value(common::env::read_env("DATABASE_TOKEN"))?;
    if !is_remote_database_url(&db_url) {
        let path = db_url.strip_prefix("file:").unwrap_or(&db_url);
        let db = Builder::new_local(path).build().await?;
        Ok(db.connect()?)
    } else {
        let db = Builder::new_remote(db_url, db_token).build().await?;
        Ok(db.connect()?)
    }
}
