use libsql::Connection;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::*;

/// 期限到達済みの未確定通報をまとめて確定する。自動ワーカーと手動操作の共通処理。
/// ロック取得は完了まで待つ（呼び出し側で上限を設けたい場合は `finalize_due_reports_with_wait` を使う）。
pub async fn finalize_due_reports(db: &Connection) -> Result<usize, AppError> {
    let guard = write_lock(db).await?.lock_owned().await;
    // 手動確定はメトリクスを持たないため None（成功件数の計上は自動ワーカー側で行う）。
    finalize_due_reports_with_guard(db, guard, None).await
}

/// 取得済みの write_lock ガードで期限切れ通報を確定する。
/// 一件ごとの BEGIN/COMMIT はガードを保持したまま回し、SQL はタイムアウトなしで完了まで待つ。
/// 一件が失敗しても既に COMMIT 済みの件数は失わず、成功件と失敗件を別々に計上する。
pub(crate) async fn finalize_due_reports_with_guard(
    db: &Connection,
    guard: tokio::sync::OwnedMutexGuard<()>,
    metrics: Option<&Metrics>,
) -> Result<usize, AppError> {
    let mut rows = db
        .query(
            "SELECT r.report_id FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE c.status = 'Reported'
               AND r.concluded_at IS NULL
               AND datetime('now') >= COALESCE(r.deadline_at, datetime(r.created_at, '+7 days'))",
            (),
        )
        .await?;
    let mut report_ids = Vec::new();
    while let Some(row) = rows.next().await? {
        let report_id: i64 = row.get(0)?;
        report_ids.push(report_id);
    }
    // read-then-BEGIN 順序を他箇所と統一するため、BEGIN 前にカーソルを閉じる。
    drop(rows);

    let mut finalized = 0usize;
    let mut failed = 0usize;
    let mut guard = guard;
    let total_reports = report_ids.len();
    for (index, report_id) in report_ids.into_iter().enumerate() {
        let (next_guard, tx) = match begin_write_tx_sql_with_guard(db, guard).await {
            Ok(pair) => pair,
            Err(error) => {
                // ADR-0013 P4: BEGIN 失敗後は残件すべてをスキップ扱いとして計上する。
                // 旧実装は 1 件しか加算しておらず、未処理件数がメトリクスから消えていた。
                let skipped = total_reports - index;
                failed += skipped;
                note_finalizer_failures(metrics, skipped);
                tracing::warn!(
                    "Moderation finalization BEGIN failed; skipped {} remaining report(s): {}",
                    skipped,
                    error
                );
                break;
            }
        };
        if let Err(error) = process_report_conclusion(&tx, report_id).await {
            // tx は drop されロールバックする。ここまでの COMMIT 済み件数は維持する。
            failed += 1;
            note_finalizer_failure(metrics);
            tracing::warn!(
                "Moderation finalization failed for report {report_id}: {}",
                error
            );
            guard = next_guard;
            continue;
        }
        match tx.commit().await {
            Ok(()) => {
                finalized += 1;
                // 一件 COMMIT ごとに成功を計上する。失敗件は finalizer_failures へ分離する。
                if let Some(metrics) = metrics {
                    note_finalizer_success(metrics, 1);
                }
            }
            Err(error) => {
                failed += 1;
                note_finalizer_failure(metrics);
                tracing::warn!(
                    "Moderation finalization COMMIT failed for report {report_id}: {}",
                    error
                );
            }
        }
        guard = next_guard;
        // 多数の通報をまとめて確定する間も executor を譲り、停止通知や
        // タイマーが進めるようにする（ロックガードは保持したまま）。
        tokio::task::yield_now().await;
    }
    if failed == 0
        && finalized == 0
        && let Some(metrics) = metrics
    {
        // 成功 0 件の記録は対象 0 件のときだけ。failed > 0（＝対象はあるが
        // 一件も確定できなかった）場合は finalizer_failures へ加算するだけに留め、
        // note_finalizer_success(0) を呼ばない。成功件は COMMIT ごとに既に計上済み。
        note_finalizer_success(metrics, 0);
    }
    Ok(finalized)
}

/// purge と同じ 2 段構造で自動確定する。
/// `lock_wait` は write_lock 取得だけに適用し、取得後の SQL は完了まで待つ。
/// `Ok(None)` はロックがビジーでスキップしたことを表す（SELECT や COMMIT の遅延ではない）。
pub(crate) async fn finalize_due_reports_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
    metrics: &Metrics,
) -> Result<Option<usize>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    finalize_due_reports_with_guard(db, guard, Some(metrics))
        .await
        .map(Some)
}

/// 周期タスクが書き込みロックの取得で待ち続けると、後続の書き込みも
/// ロック待ちのキューに並んで詰まるため、周期回収だけは短時間で諦める。
pub(crate) const PURGE_LOCK_WAIT: Duration = Duration::from_secs(2);

/// 起動時の回収も無期限に write_lock を待つと、同じプロセスのロック保持中に
/// `finalizer.await` が止まり起動・停止が固まるため上限を設ける。
/// タイムアウト時は warn を出して回収をスキップし起動を続行する。
pub(crate) const STARTUP_LOCK_WAIT: Duration = Duration::from_secs(30);

/// 期限切れリフレッシュトークンを削除する。期限切れレコードは認証に使えず、
/// 保持しても盗用検知の意味がないため、定期的に回収してDBの増大を防ぐ。
/// `lock_wait` は write_lock 取得だけに適用し、取得後の SQL は完了まで待つ。
/// `Ok(None)` はロックがビジーでスキップしたことを表す。
pub(crate) async fn purge_expired_refresh_tokens_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
) -> Result<Option<u64>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    // `expires_at` は chrono の to_rfc3339()（小数秒 0/3/6/9 桁・タイムゾーン表記は
    // Z / +HH:MM）で保存されるため、文字列の辞書順比較では表記の差で前後が逆転する。
    // ここでは SQLite の datetime() で両辺を UTC の SQL datetime に正規化して比較する。
    // Rust 側で全行を読んでパースする方式もあり得るが、書き込みロック保持中に
    // 全走査するのはコストが大きく、既存の ban 判定などと同じ SQL 側正規化を採用した
    // （lib.rs の ensure_user_not_banned と同じ方針）。秒未満の切り捨ては単調なので
    // 実際に期限切れのトークンが取り残されることはなく、高々 1 秒早く回収されるだけ。
    let now = chrono::Utc::now().to_rfc3339();
    let (_write_guard, tx) = begin_write_tx_sql_with_guard(db, guard).await?;
    tx.execute(
        "DELETE FROM refresh_tokens WHERE datetime(expires_at) <= datetime(?)",
        [now],
    )
    .await?;
    let deleted = tx.changes();
    tx.commit().await?;
    Ok(Some(deleted))
}

/// 周期用: ロック取得だけ `PURGE_LOCK_WAIT` を待ち、ビジーならスキップする。
pub(crate) async fn purge_expired_refresh_tokens(db: &Connection) -> Result<Option<u64>, AppError> {
    purge_expired_refresh_tokens_with_wait(db, Some(PURGE_LOCK_WAIT)).await
}

/// revoked_sessions の purge に使う共通カットオフ（DB とメモリで同じ閾値を使う単一情報源）。
pub(crate) fn revoked_session_purge_cutoff() -> String {
    let cutoff = chrono::Utc::now() - chrono::Duration::seconds(oidc::SESSION_TTL_SECS + 60);
    cutoff.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 古い失効 sid を回収する。失効sid を持つ JWT は最大 SESSION_TTL_SECS で
/// 期限切れになるため、それより古いレコードを削除しても失効は復活しない。
/// リフレッシュ時は常に新しい sid が発行されるため再利用の心配もない。
#[cfg(test)]
pub(crate) async fn purge_stale_revoked_sessions_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
) -> Result<Option<u64>, AppError> {
    purge_stale_revoked_sessions_with_cache(db, lock_wait, None).await
}

/// DB の DELETE が成功したとき、同じカットオフで削除された sid を positive-only
/// キャッシュ（メモリの revoked_sessions）からも反映的に削除する。
///
/// DB が正本なので `is_session_revoked` の miss 時 DB 照会は維持する。コミット前に
/// 削除対象 sid を読み取り、コミット成功後だけメモリへ反映する（purge 失敗時は
/// キャッシュを残す）。`cache = None` の既存呼び出しは DB のみを回収する。
pub(crate) async fn purge_stale_revoked_sessions_with_cache(
    db: &Connection,
    lock_wait: Option<Duration>,
    cache: Option<&Mutex<HashSet<String>>>,
) -> Result<Option<u64>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    let cutoff = revoked_session_purge_cutoff();
    // write_lock ガードを保持しているため、この読み取りと後続 DELETE の間に
    // 他ライターが BEGIN して割り込むことはない。
    let mut stale_sids = Vec::new();
    if cache.is_some() {
        let mut rows = db
            .query(
                "SELECT sid FROM revoked_sessions WHERE revoked_at <= ?",
                [cutoff.clone()],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            stale_sids.push(row.get::<String>(0)?);
        }
    }
    let (_write_guard, tx) = begin_write_tx_sql_with_guard(db, guard).await?;
    tx.execute(
        "DELETE FROM revoked_sessions WHERE revoked_at <= ?",
        [cutoff],
    )
    .await?;
    let deleted = tx.changes();
    tx.commit().await?;
    if let Some(cache) = cache {
        let mut sessions = cache
            .lock()
            .map_err(|_| AppError::Internal("session store is poisoned".to_string()))?;
        for sid in stale_sids {
            sessions.remove(&sid);
        }
    }
    Ok(Some(deleted))
}

/// 周期用: ロック取得だけ `PURGE_LOCK_WAIT` を待ち、ビジーならスキップする。
#[cfg(test)]
pub(crate) async fn purge_stale_revoked_sessions(db: &Connection) -> Result<Option<u64>, AppError> {
    purge_stale_revoked_sessions_with_wait(db, Some(PURGE_LOCK_WAIT)).await
}

/// 失効レコードの共通保持期間（秒）。リフレッシュトークンの有効期間
/// （`oidc::REFRESH_TTL_SECS` = 30 日）に 60 秒のマージンを加えた値。
/// `revoked_subs` は refresh のセッション延長拒否にも使うため、
/// refresh token が有効な 30 日間は失効閾値を残さないと失効が復活する。
/// セッション TTL（24h）だけでは refresh の残存期間をカバーできない。
pub(crate) const REVOCATION_RETENTION_SECS: i64 = 30 * 24 * 60 * 60 + 60;

/// 古い sub 失効閾値を回収する。閾値より前に発行された JWT は最大
/// SESSION_TTL_SECS で期限切れになるが、未使用の refresh token は
/// REFRESH_TTL_SECS（30 日）残るため、その期間は失効閾値を保持する。
/// 共通保持期間（REVOCATION_RETENTION_SECS）より古い閾値だけが不要になる。
pub(crate) async fn purge_stale_revoked_subs_with_wait(
    db: &Connection,
    lock_wait: Option<Duration>,
) -> Result<Option<u64>, AppError> {
    let Some(guard) = acquire_purge_lock(db, lock_wait).await? else {
        return Ok(None);
    };
    let cutoff = chrono::Utc::now().timestamp() - REVOCATION_RETENTION_SECS;
    let (_write_guard, tx) = begin_write_tx_sql_with_guard(db, guard).await?;
    tx.execute("DELETE FROM revoked_subs WHERE revoked_at <= ?", [cutoff])
        .await?;
    let deleted = tx.changes();
    tx.commit().await?;
    Ok(Some(deleted))
}

/// 周期用: ロック取得だけ `PURGE_LOCK_WAIT` を待ち、ビジーならスキップする。
pub(crate) async fn purge_stale_revoked_subs(db: &Connection) -> Result<Option<u64>, AppError> {
    purge_stale_revoked_subs_with_wait(db, Some(PURGE_LOCK_WAIT)).await
}

/// 1 回の回収処理が成功したことを finalizer メトリクスへ反映する。
/// 件数だけを加算し、レコードの値や CID は一切保持しない。
pub(crate) fn note_finalizer_success(metrics: &Metrics, processed: u64) {
    if processed > 0 {
        metrics
            .finalizer_processed
            .fetch_add(processed, std::sync::atomic::Ordering::Relaxed);
    }
    metrics.finalizer_last_success_secs.store(
        chrono::Utc::now().timestamp().max(0) as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// 一件の自動確定失敗を成功率とは分離して失敗カウンタへ反映する。
pub(crate) fn note_finalizer_failure(metrics: Option<&Metrics>) {
    note_finalizer_failures(metrics, 1);
}

/// ADR-0013 P4: 複数件を一括でスキップしたときの失敗数をまとめて計上する。
pub(crate) fn note_finalizer_failures(metrics: Option<&Metrics>, count: usize) {
    if let Some(metrics) = metrics
        && count > 0
    {
        metrics
            .finalizer_failures
            .fetch_add(count as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 周期 tick でキー付きレート制限の古い IP キーを回収する。
///
/// governor 0.10.4 の `retain_recent()` は、バケットが初期状態と区別できない
/// （=直近の利用から十分な時間が経過した）キーを破棄する。続く
/// `shrink_to_fit()` でバッキング store の容量も縮める。キー数はメトリクスへ
/// 記録し、IP キーの単調増加を監視できるようにする。
pub(crate) fn sweep_rate_limiter_keys(rate_limit: Option<&RateLimitState>, metrics: &Metrics) {
    let Some(limit) = rate_limit else {
        return;
    };
    limit.limiter.retain_recent();
    limit.limiter.shrink_to_fit();
    if limit.limiter.len() >= limit.max_keys {
        tracing::warn!(
            "Rate limiter key count at or above cap {} after sweep; rejecting new checks until keys expire",
            limit.max_keys
        );
    }
    metrics.rate_limiter_keys.store(
        limit.limiter.len() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    metrics
        .rate_limiter_sweeps
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// レート制限キー sweep 専用タスク。finalize 周期とは独立に
/// `interval` ごとに回収する。停止シグナルで終了する。
pub(crate) async fn run_rate_limit_sweeper(
    rate_limit: Option<Arc<RateLimitState>>,
    metrics: Arc<Metrics>,
    mut shutdown: tokio::sync::watch::Receiver<()>,
    interval: Duration,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // 起動直後の即時 tick は消費する
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                sweep_rate_limiter_keys(rate_limit.as_deref(), metrics.as_ref());
            }
            _ = shutdown.changed() => {
                tracing::info!("Rate limit sweeper stopped");
                break;
            }
        }
    }
}

/// 起動中に動作する自動確定ワーカー。停止シグナルで終了する。
/// 周期 finalizer が共有する回収対象（引数数を 7 以下に保つためのまとめ）。
pub(crate) struct FinalizerCleanupContext {
    pub(crate) rate_limit: Option<Arc<RateLimitState>>,
    pub(crate) revoked_sessions: Option<Arc<Mutex<HashSet<String>>>>,
}

#[cfg(test)]
pub(crate) async fn run_moderation_finalizer(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    rate_limit: Option<Arc<RateLimitState>>,
) {
    run_moderation_finalizer_with_cleanup(
        db,
        oidc,
        interval,
        shutdown,
        metrics,
        FinalizerCleanupContext {
            rate_limit,
            revoked_sessions: None,
        },
    )
    .await;
}

/// revoked_sessions の positive-only キャッシュも周期回収の対象にする版。
/// 本番の `run()` は `AppState::revoked_sessions` を渡す。既存シグネチャは維持する。
pub(crate) async fn run_moderation_finalizer_with_cleanup(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    cleanup: FinalizerCleanupContext,
) {
    run_moderation_finalizer_with_startup_wait_and_cleanup(
        db,
        oidc,
        interval,
        STARTUP_LOCK_WAIT,
        shutdown,
        metrics,
        cleanup,
    )
    .await;
}

/// 既存テスト呼び出し互換のラッパー（キャッシュ反映なし）。
#[cfg(test)]
pub(crate) async fn run_moderation_finalizer_with_startup_wait(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    startup_lock_wait: Duration,
    shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    rate_limit: Option<Arc<RateLimitState>>,
) {
    run_moderation_finalizer_with_startup_wait_and_cleanup(
        db,
        oidc,
        interval,
        startup_lock_wait,
        shutdown,
        metrics,
        FinalizerCleanupContext {
            rate_limit,
            revoked_sessions: None,
        },
    )
    .await;
}

/// 本体。起動時ロック待ちの上限を差し替えられるようにしてある（テストは短い値で呼ぶ）。
pub(crate) async fn run_moderation_finalizer_with_startup_wait_and_cleanup(
    db: Arc<Connection>,
    oidc: Option<Arc<oidc::OidcState>>,
    interval: Duration,
    startup_lock_wait: Duration,
    mut shutdown: tokio::sync::watch::Receiver<()>,
    metrics: Arc<Metrics>,
    cleanup: FinalizerCleanupContext,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // 起動直後の即時 tick は消費する

    // 起動前に既に停止通知が出ていれば、ロック取得を試さずに終了する。
    if shutdown.borrow().has_changed() {
        tracing::info!("Moderation finalizer stopped before startup cleanup");
        return;
    }

    // 起動時回収は上限付きで待つ。停止通知が来たら待機を打ち切って起動を続行する。
    // 専用 clone の changed() を使うことで、周期ループが見る shutdown を消費しない。
    let mut startup_shutdown = shutdown.clone();
    tokio::select! {
        _ = startup_shutdown.changed() => {
            tracing::info!("Moderation finalizer stopped during startup cleanup");
            return;
        }
        _ = run_startup_cleanup(
            db.as_ref(),
            oidc.as_ref(),
            startup_lock_wait,
            metrics.as_ref(),
            cleanup.revoked_sessions.as_deref(),
        ) => {}
    }

    // tick 中のロック待ちでも停止通知があれば即座に打ち切る。
    // 専用 clone を使い、外側のループが見る shutdown を消費しないようにする。
    let mut tick_shutdown = shutdown.clone();
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                metrics
                    .finalizer_ticks
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // 機微 API のレート制限は IP キーが増え続けるため、同じ tick で回収する。
                sweep_rate_limiter_keys(cleanup.rate_limit.as_deref(), metrics.as_ref());
                tokio::select! {
                    _ = run_periodic_cleanup(
                        db.as_ref(),
                        oidc.as_ref(),
                        metrics.as_ref(),
                        cleanup.revoked_sessions.as_deref(),
                    ) => {}
                    _ = tick_shutdown.changed() => {
                        tracing::info!("Moderation finalizer stopped");
                        break;
                    }
                }
            }
            _ = shutdown.changed() => {
                tracing::info!("Moderation finalizer stopped");
                break;
            }
        }
    }
}

/// 1 tick 分の周期回収。purge 群は既に 2 段構造で、
/// 自動確定もここで同じ 2 段構造にする。
pub(crate) async fn run_periodic_cleanup(
    db: &Connection,
    oidc: Option<&Arc<oidc::OidcState>>,
    metrics: &Metrics,
    revoked_sessions: Option<&Mutex<HashSet<String>>>,
) {
    // 周期実行は purge 関数側で write_lock 取得だけを短時間待ち、
    // 取得できたら SQL はタイムアウトなしで完了させる（外側からは timeout で包まない）。
    match purge_expired_refresh_tokens(db).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} expired refresh token(s)", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Refresh token purge failed: {}", error);
        }
    }
    match purge_stale_revoked_sessions_with_cache(db, Some(PURGE_LOCK_WAIT), revoked_sessions).await
    {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked session(s)", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked session purge failed: {}", error);
        }
    }
    match purge_stale_revoked_subs(db).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked sub(s)", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked sub purge failed: {}", error);
        }
    }
    // 認証リクエストが来ないままだと register/take の掃除が走らないため、
    // 周期 tick でも期限切れ pending を回収する。
    if let Some(oidc) = oidc {
        let count = oidc.sweep_expired_pending();
        if count > 0 {
            tracing::info!("Purged {} expired OIDC pending authorization(s)", count);
        }
        note_finalizer_success(metrics, count as u64);
    }
    // 周期の自動確定も purge 群と同じ 2 段構造:
    // ロック取得だけ PURGE_LOCK_WAIT で待ち、取得後は SELECT/COMMIT を
    // タイムアウトなしで件数分すべて完了させる。
    // 一件ごとの COMMIT で成功を計上し、失敗件は finalizer_failures へ分離する。
    // "busy" はロック取得を諦めたときだけ警告し、SQL の遅延を誤報しない。
    match finalize_due_reports_with_wait(db, Some(PURGE_LOCK_WAIT), metrics).await {
        Ok(Some(count)) => {
            // 成功件は COMMIT ごとに計上済み。ここでは二重加算しない。
            if count > 0 {
                tracing::info!("Auto-finalized {} moderation report(s)", count);
            }
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization skipped: write lock is busy");
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization failed: {}", error);
        }
    }
}

/// 起動時だけの回収。ロック取得は `lock_wait` で上限を設け、
/// ビジーなら warn を出して次へ進み、起動を止めない。
pub(crate) async fn run_startup_cleanup(
    db: &Connection,
    oidc: Option<&Arc<oidc::OidcState>>,
    lock_wait: Duration,
    metrics: &Metrics,
    revoked_sessions: Option<&Mutex<HashSet<String>>>,
) {
    // 起動時に一度、期限切れリフレッシュトークンを回収する。
    match purge_expired_refresh_tokens_with_wait(db, Some(lock_wait)).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} expired refresh token(s) on startup", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Refresh token purge skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Refresh token purge failed on startup: {}", error);
        }
    }
    match purge_stale_revoked_sessions_with_cache(db, Some(lock_wait), revoked_sessions).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked session(s) on startup", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked session purge skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked session purge failed on startup: {}", error);
        }
    }
    match purge_stale_revoked_subs_with_wait(db, Some(lock_wait)).await {
        Ok(Some(0)) => note_finalizer_success(metrics, 0),
        Ok(Some(count)) => {
            note_finalizer_success(metrics, count);
            tracing::info!("Purged {} stale revoked sub(s) on startup", count);
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked sub purge skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Revoked sub purge failed on startup: {}", error);
        }
    }
    // pending はメモリ上にあり再起動時は空だが、register/take 以外の経路でも
    // 期限切れを回収できるよう起動時にも sweep しておく。
    if let Some(oidc) = oidc {
        let count = oidc.sweep_expired_pending();
        if count > 0 {
            tracing::info!(
                "Purged {} expired OIDC pending authorization(s) on startup",
                count
            );
        }
        note_finalizer_success(metrics, count as u64);
    }

    // 最初の tick まで待つと再起動直後の期限切れ通報が最大 interval のあいだ
    // 未確定のまま残るため、起動時にも一度だけ確定処理を走らせる。
    // ロック待ちは上限付きで、取得後は件数分を完了まで処理する。
    // 成功件は COMMIT ごとに計上済みなので、ここでは加算しない。
    match finalize_due_reports_with_wait(db, Some(lock_wait), metrics).await {
        Ok(Some(count)) => {
            if count > 0 {
                tracing::info!("Auto-finalized {} moderation report(s) on startup", count)
            }
        }
        Ok(None) => {
            metrics
                .finalizer_lock_busy
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization skipped on startup: write lock is busy")
        }
        Err(error) => {
            metrics
                .finalizer_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Moderation finalization failed on startup: {}", error);
        }
    }
}
