use axum::{
    Json,
    extract::{Path, State},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

use crate::*;

/// GET /mod/reports の取得上限。全行を Vec 化しないよう SQL の LIMIT にバインドする。
pub const MAX_REPORT_LIST: i64 = 500;
/// GET /content/{cid}/audit の取得上限。全行を Vec 化しないよう SQL の LIMIT にバインドする。
pub const MAX_AUDIT_LIST: i64 = 500;

#[derive(Serialize, Deserialize)]
pub struct ReportResponse {
    pub report_id: i64,
    pub target_cid: String,
    pub reason: String,
    pub created_at: String,
    pub status: String,
}

pub async fn list_reports(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
) -> Result<Json<Vec<ReportResponse>>, AppError> {
    let mut rows = state
        .db
        .query(
            "SELECT r.report_id, r.target_cid, r.reason, r.created_at, c.status 
             FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE c.status = 'Reported'
             ORDER BY r.created_at DESC
             LIMIT ?",
            libsql::params![MAX_REPORT_LIST],
        )
        .await?;

    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        // DB には全文を保持したまま、一覧レスポンスには要約だけを返す。
        let reason: String = row.get(2)?;
        items.push(ReportResponse {
            report_id: row.get(0)?,
            target_cid: row.get(1)?,
            reason: common::summarize_reason(&reason),
            created_at: row.get(3)?,
            status: row.get(4)?,
        });
    }
    Ok(Json(items))
}

pub async fn list_transactions(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
) -> Result<Json<Vec<TransactionResponse>>, AppError> {
    // 全件返却は不要。認証主体自身が sender / receiver である取引だけを返す
    // （他ユーザー間の取引は漏えいさせない）。export.rs のスコープと同じ基準。
    let sub = claims.sub.clone();
    let mut rows = state
        .db
        .query(
            "SELECT tx_id, cid, sender_hash, receiver_hash, amount, tx_hash, created_at 
             FROM transactions WHERE sender_hash = ? OR receiver_hash = ?
             ORDER BY created_at DESC LIMIT 100",
            libsql::params![sub.clone(), sub],
        )
        .await?;

    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(TransactionResponse {
            tx_id: row.get(0)?,
            cid: row.get(1)?,
            sender_hash: row.get(2)?,
            receiver_hash: row.get(3)?,
            amount: row.get(4)?,
            tx_hash: row.get(5)?,
            created_at: row.get(6)?,
        });
    }
    Ok(Json(items))
}

pub async fn get_content_audit(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<Vec<AuditLogResponse>>, AppError> {
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }

    // 全行を Vec 化しないよう取得件数を MAX_AUDIT_LIST に制限し、
    // 最新 500 件を新しい順（log_id DESC）で返す。
    // 古い行は API からは参照できないため、完全な検証には署名付きエクスポート / DB を使用する。
    // なお本レスポンスは previous_log_hash を含まず reason もマスクされるため、
    // レスポンス単体でのハッシュ連鎖検証は成立しない。
    let mut rows = state
        .db
        .query(
            "SELECT log_id, cid, old_status, new_status, changed_by, reason, created_at, entry_hash 
             FROM content_audit_log WHERE cid = ? ORDER BY log_id DESC
             LIMIT ?",
            libsql::params![cid, MAX_AUDIT_LIST],
        )
        .await?;

    let mut logs = Vec::new();
    while let Some(row) = rows.next().await? {
        // DB には全文を保持したまま、表示用のレスポンスには要約だけを返す。
        // ハッシュ検証に使う entry_hash は DB の生値をそのまま返し、変更しない。
        let reason: Option<String> = row.get(5)?;
        logs.push(AuditLogResponse {
            log_id: row.get(0)?,
            cid: row.get(1)?,
            old_status: row.get(2)?,
            new_status: row.get(3)?,
            changed_by: row.get(4)?,
            reason: reason.map(|text| common::summarize_reason(&text)),
            created_at: row.get(6)?,
            entry_hash: row.get(7)?,
        });
    }
    Ok(Json(logs))
}

pub async fn mod_report(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
    Json(report): Json<Report>,
) -> Result<Json<bool>, AppError> {
    if !is_safe_cid(&report.target_cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }
    // Free-text reason guard: reject empty input and oversized payloads
    // before touching the DB. The exact moderation policy is pending
    // ADR-0004; this only enforces basic input hygiene.
    let reason = report.reason.trim();
    if reason.is_empty() || reason.len() > common::MAX_REPORT_REASON_BYTES {
        return Err(AppError::BadRequest("Invalid report reason".to_string()));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;

    // The target must exist and must not already be under review. Duplicate
    // reports while a review is pending would create parallel report rows
    // that all resolve against the same content status.
    let mut rows = tx
        .query(
            "SELECT status FROM contents WHERE cid = ?",
            [report.target_cid.clone()],
        )
        .await?;
    let current_status: String = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => return Err(AppError::NotFound),
    };
    // 1 行読取後に明示的に解放してから後続の tx.query / tx.execute を発行する。
    // 他ハンドラと read-then-write 順序を統一する（ADR-0013 P4 item9）。
    drop(rows);
    if current_status == "Reported" {
        return Err(AppError::BadRequest(
            "Content is already under review".to_string(),
        ));
    }

    // ADR-0004: 確定から30日以内の再通報は異議として受理する。
    // 元の確定を上書きせず、新しい通報行を appeal_of で関連付ける。
    let mut prior_rows = tx
        .query(
            "SELECT report_id, created_at FROM reports
             WHERE target_cid = ? AND concluded_at IS NOT NULL
               AND datetime('now') <= datetime(concluded_at, '+30 days')
             ORDER BY concluded_at DESC, report_id DESC LIMIT 1",
            [report.target_cid.clone()],
        )
        .await?;
    let (appeal_of, prior_created_at): (Option<i64>, Option<String>) =
        match prior_rows.next().await? {
            Some(row) => (Some(row.get(0)?), row.get(1)?),
            None => (None, None),
        };
    drop(prior_rows);

    // ADR-0004 R2-AUTHZ: 異議（appeal_of 付き再通報）は元通報者または
    // コンテンツ所有者だけが申し立てられる。それ以外の主体は 403 の固定文言で拒否する。
    // reports 表に reporter_hash 列はないため、元通報者は通報時に更新された
    // content_audit_log の changed_by（reason が "User report:" の行）から導出する。
    // appeal_of が指す通報に紐づく通報者を特定するため、その通報の created_at に
    // 最も近い監査行を選ぶ（CID 内で最古の行を選ぶと別審査の通報者を誤認する）。
    // 監査行が存在しない（既存データ）場合は fail-closed で所有者のみを受理する。
    if appeal_of.is_some() {
        let mut owner_rows = tx
            .query(
                "SELECT owner_hash FROM contents WHERE cid = ?",
                [report.target_cid.clone()],
            )
            .await?;
        let owner_hash: Option<String> = match owner_rows.next().await? {
            Some(row) => row.get(0)?,
            None => None,
        };
        drop(owner_rows);
        let is_content_owner = owner_hash.as_deref() == Some(_claims.sub.as_str());

        // created_at が欠損しているとき julianday('') は NULL となり距離比較が無効化され、
        // 最古の監査行を誤って元通報者と認めてしまう。fail-closed で所有者のみ受理する。
        let prior_reporter: Option<String> = if let Some(created_at) = &prior_created_at {
            let mut reporter_rows = tx
                .query(
                    "SELECT changed_by FROM content_audit_log
                     WHERE cid = ? AND reason LIKE 'User report:%'
                     ORDER BY abs(julianday(created_at) - julianday(?)) ASC, log_id ASC LIMIT 1",
                    [report.target_cid.clone(), created_at.clone()],
                )
                .await?;
            // changed_by は NULL 許容列のため Option で読む。
            let reporter = match reporter_rows.next().await? {
                Some(row) => row.get(0)?,
                None => None,
            };
            drop(reporter_rows);
            reporter
        } else {
            None
        };
        let is_prior_reporter = prior_reporter.as_deref() == Some(_claims.sub.as_str());

        if !is_content_owner && !is_prior_reporter {
            return Err(AppError::Forbidden(
                "Appeal is restricted to the original reporter or content owner".to_string(),
            ));
        }

        // 同一 CID の異議は 30 日以内に 1 回まで。直近 30 日以内に異議が
        // 登録済みなら、追加の異議は 403 の固定文言で拒否する（運用者承認の代理）。
        let mut appeal_rows = tx
            .query(
                "SELECT COUNT(*) FROM reports
                 WHERE target_cid = ? AND appeal_of IS NOT NULL
                   AND datetime('now') <= datetime(created_at, '+30 days')",
                [report.target_cid.clone()],
            )
            .await?;
        let recent_appeals: i64 = match appeal_rows.next().await? {
            Some(row) => row.get(0)?,
            None => 0,
        };
        drop(appeal_rows);
        if recent_appeals > 0 {
            return Err(AppError::Forbidden(
                "Appeal cooldown: only one appeal per CID within 30 days".to_string(),
            ));
        }
    }

    match appeal_of {
        Some(prior_id) => {
            tx.execute(
                "INSERT INTO reports (target_cid, reason, deadline_at, appeal_of)
                 VALUES (?, ?, datetime('now', '+7 days'), ?)",
                (report.target_cid.clone(), reason.to_string(), prior_id),
            )
            .await
        }
        None => {
            tx.execute(
                "INSERT INTO reports (target_cid, reason, deadline_at)
                 VALUES (?, ?, datetime('now', '+7 days'))",
                (report.target_cid.clone(), reason.to_string()),
            )
            .await
        }
    }
    .map_err(|e| AppError::Internal(format!("DB Insert failed: {}", e)))?;

    let audit_reason = if appeal_of.is_some() {
        format!("ADR-0004 appeal filed: {}", reason)
    } else {
        format!("User report: {}", reason)
    };

    // Use forensic helper to update status and log it
    update_content_status(
        &tx,
        &report.target_cid,
        "Reported",
        &_claims.sub, // The reporter's hash
        &audit_reason,
    )
    .await?;

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;

    Ok(Json(true))
}

/// 票数集計で「現在 BAN 中の投票者」を除外するための共通述語。
///
/// `v` = votes, `u` = users の別名で使う。判定は `ensure_user_not_banned` と同じ:
/// BAN は `is_banned = TRUE` かつ `ban_until` が NULL（無期限）または未来。
/// 期限切れ（`ban_until <= now`）は判定上 BAN 解除済みなので票を残す。
/// `users` に該当行がない投票者も BAN 情報がないため票を残す（LEFT JOIN と併用）。
pub(crate) const VOTE_NOT_FROM_BANNED_VOTER_SQL: &str = "(u.user_hash IS NULL OR COALESCE(u.is_banned, FALSE) = FALSE OR (u.ban_until IS NOT NULL AND u.ban_until <= datetime('now')))";

/// ADR-0004: 確定に必要な実効票数（定足数）。
/// 確定処理・理由文字列・統計クエリの3箇所で単一の値として使う。
pub(crate) const QUORUM_VOTES: i64 = 3;

/// ADR-0004: 期限到達済みの通報を集計して確定する。
///
/// - 投票期間（7日。`deadline_at` 未設定時は `created_at + 7 days`）が終わる前は
///   何もしない。3票到達による即時確定は行わない。
/// - 定足数（3票）未達なら通報を棄却し、コンテンツを `Approved` に戻す。
/// - 同数は公開継続リスクを避けて `Rejected` とする。
/// - 確定済み・レビュー対象外の通報は冪等に無視する。
/// - 投票後に BAN された Juror の票は定足数に算入しない（期限切れ BAN は算入する）。
pub async fn process_report_conclusion(
    tx: &libsql::Transaction,
    report_id: i64,
) -> Result<(), AppError> {
    let mut report_rows = tx
        .query(
            "SELECT r.target_cid, c.status, r.concluded_at,
                    CASE WHEN datetime('now') >= COALESCE(r.deadline_at, datetime(r.created_at, '+7 days'))
                         THEN 1 ELSE 0 END AS due
             FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE r.report_id = ?",
            [report_id],
        )
        .await?;

    let (cid, content_status, concluded_at, due) = match report_rows.next().await? {
        Some(row) => {
            let cid: String = row.get(0)?;
            let content_status: String = row.get(1)?;
            let concluded_at: Option<String> = row.get(2)?;
            let due: i64 = row.get(3)?;
            (cid, content_status, concluded_at, due)
        }
        None => return Ok(()),
    };
    // 1 行読んだ時点で Rows を明示的に解放してから後続の tx.execute を発行する。
    // migration.rs と同じ read-then-write 順序に統一する。
    drop(report_rows);

    if due == 0 || content_status != "Reported" || concluded_at.is_some() {
        return Ok(());
    }

    // 1. Tally votes（BAN 済み Juror の票は除外。期限切れ BAN の票は残す）
    let mut rows = tx
        .query(
            &format!(
                "SELECT v.vote_result, COUNT(*) AS cnt
                 FROM votes v
                 LEFT JOIN users u ON u.user_hash = v.voter_hash
                 WHERE v.report_id = ? AND {VOTE_NOT_FROM_BANNED_VOTER_SQL}
                 GROUP BY v.vote_result"
            ),
            [report_id],
        )
        .await?;

    let mut approve_count: i64 = 0;
    let mut reject_count: i64 = 0;

    while let Some(row) = rows.next().await? {
        let result: String = row.get(0)?;
        let count: i64 = row.get(1)?;
        if result == "Approve" {
            approve_count = count;
        } else if result == "Reject" {
            reject_count = count;
        }
    }
    // 集計用カーソルも更新前に解放し、読み取りカーソルを残したまま
    // update_content_status / tx.execute を呼ばないようにする。
    drop(rows);

    let total_votes = approve_count + reject_count;
    let (final_status, reason) = if total_votes >= QUORUM_VOTES {
        // ADR-0004: 同数は公開継続リスクを避けて Rejected 側に倒す。
        let status = if reject_count >= approve_count {
            "Rejected"
        } else {
            "Approved"
        };
        (
            status,
            format!(
                "ADR-0004 conclusion: {} Approve, {} Reject",
                approve_count, reject_count
            ),
        )
    } else {
        (
            "Approved",
            format!(
                "ADR-0004 quorum not met: {} votes (need {}); report dismissed",
                total_votes, QUORUM_VOTES
            ),
        )
    };

    update_content_status(tx, &cid, final_status, "SYSTEM_GOVERNANCE", &reason).await?;
    tx.execute(
        "UPDATE reports SET concluded_at = datetime('now') WHERE report_id = ?",
        [report_id],
    )
    .await?;

    Ok(())
}

/// ADR-0004: 期限到達済みの通報を明示的に確定する（HTTP ハンドラ専用）。
/// 手動 finalize は `require_moderation_operator` で運用者に限定し、
/// 未設定・未登録・BAN 済みの主体は 403 で拒否する。
/// スケジューラ経路（`finalize_due_reports*` / `process_report_conclusion`）は
/// 本認可の対象外とし、期限到達済み通報の自動確定は認可なしで継続する。
/// 期限内に呼ばれても早期確定は行わず、何も変更しない。冪等。
pub async fn finalize_report(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(report_id): Path<i64>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    if report_id <= 0 {
        return Err(AppError::BadRequest("Invalid report id".to_string()));
    }
    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM reports WHERE report_id = ?", [report_id])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    // 1 行読んだ時点で Rows を明示的に解放してから process_report_conclusion を発行する。
    // migration.rs と同じ read-then-write 順序に統一する。
    drop(rows);
    process_report_conclusion(&tx, report_id).await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct BanRequest {
    pub reason: String,
    pub duration_days: Option<i64>,
}

#[derive(Deserialize)]
pub struct ModerationActionRequest {
    pub reason: String,
}

/// 運用理由の基本検証。前後空白を除去し、空・過大な入力を拒否する。
pub(crate) fn validated_moderation_reason(reason: &str) -> Result<&str, AppError> {
    let trimmed = reason.trim();
    if trimmed.is_empty() || trimmed.len() > 2000 {
        return Err(AppError::BadRequest(
            "Invalid moderation reason".to_string(),
        ));
    }
    Ok(trimmed)
}

/// ADR-0004: 特権操作はこのデプロイで設定された運用者だけが実行できる。
/// 未設定・BAN済みの主体は拒否する（フェイルクローズ）。
pub(crate) async fn require_moderation_operator(
    state: &AppState,
    actor: &str,
) -> Result<(), AppError> {
    if !state.moderation_operators.contains(actor) {
        return Err(AppError::Forbidden(
            "Moderation operator is not configured for this account".to_string(),
        ));
    }
    ensure_user_not_banned(state.db.as_ref(), actor).await?;
    Ok(())
}

/// 運用判断の記録。DEC-04 の第三者検証可能な監査ではなく、運用ログである。
pub(crate) async fn record_governance_action(
    tx: &libsql::Transaction,
    action: &str,
    target: &str,
    actor: &str,
    reason: &str,
    details: Option<String>,
) -> Result<(), AppError> {
    // 必ず呼び出し側の書き込み tx に載せる（生 Connection は受け取らない）。
    tx.execute(
        "INSERT INTO governance_audit_log (action, target, actor_hash, reason, details)
         VALUES (?, ?, ?, ?, ?)",
        (action, target, actor, reason, details),
    )
    .await?;
    Ok(())
}

/// ADR-0004: 自動BANは行わない。運用者が証跡を確認して判断し、根拠と期間を記録する。
pub async fn ban_user(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(user_hash): Path<String>,
    Json(body): Json<BanRequest>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    let reason = validated_moderation_reason(&body.reason)?;
    let user_hash = user_hash.trim();
    if user_hash.is_empty() {
        return Err(AppError::BadRequest("Invalid user hash".to_string()));
    }
    if let Some(days) = body.duration_days
        && !(1..=3650).contains(&days)
    {
        return Err(AppError::BadRequest("Invalid ban duration".to_string()));
    }
    if user_hash == claims.sub {
        return Err(AppError::BadRequest(
            "Operators cannot ban themselves".to_string(),
        ));
    }

    // BAN 以前に発行された JWT は 24h 有効なまま残るため、sub の失効閾値を
    // 現在時刻で記録して AuthClaims の検証で即座に拒否する。OIDC の
    // back-channel logout と同じ順序・同じヘルパを使う。
    // 再起動窓を塞ぐため、閾値は users 更新と同じ tx で先にコミットする。
    let revoked_at = chrono::Utc::now().timestamp() as usize;

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM users WHERE user_hash = ?", [user_hash])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    // read-then-write 順序を統一するため、書き込み前にカーソルを閉じる。
    drop(rows);
    // 期間付き BAN は ban_until に期限を記録する。NULL は無期限を表す。
    // duration_days は上流で 1..=3650 に検証済みのため文字列連結による SQL 注入はないが、
    // 引数としてバインドして日数を組み立てる。
    // 有効な BAN 済み（0 行）のみ再送として扱い、監査行の重複と期限の暗黙延長を防ぐ。
    // 期限切れの期間付き BAN の再 BAN、および有効な期間付き BAN の無期限化も
    // CAS で許可し、監査行を追加する（同一内容の無期限再送だけをスキップ）。
    // 閾値 UPSERT と下流のトークン消費は両分岐で必ず実行する（未使用トークン残存を防ぐ）。
    let already_banned = if let Some(days) = body.duration_days {
        let updated = tx
            .execute(
                "UPDATE users SET is_banned = TRUE, banned_at = datetime('now'),
                        ban_until = datetime('now', '+' || ? || ' days')
                 WHERE user_hash = ? AND (is_banned = FALSE
                       OR (ban_until IS NOT NULL AND ban_until <= datetime('now')))",
                libsql::params![days, user_hash.to_string()],
            )
            .await?;
        updated == 0
    } else {
        let updated = tx
            .execute(
                "UPDATE users SET is_banned = TRUE, banned_at = datetime('now'), ban_until = NULL
                 WHERE user_hash = ? AND (is_banned = FALSE
                       OR ban_until IS NOT NULL)",
                [user_hash],
            )
            .await?;
        updated == 0
    };
    let details = match body.duration_days {
        Some(days) => Some(format!("{{\"duration_days\":{days}}}")),
        None => Some("{\"indefinite\":true}".to_string()),
    };
    if !already_banned {
        record_governance_action(&tx, "BAN", user_hash, &claims.sub, reason, details).await?;
    }
    // プロセス再起動後も失効を維持するため、DB 側の閾値を users 更新と同じ
    // トランザクションで確定する。より新しい閾値だけを反映し、古い値で
    // 上書きされないようにする。
    tx.execute(
        "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)
         ON CONFLICT(sub) DO UPDATE SET revoked_at = excluded.revoked_at,
             updated_at = CURRENT_TIMESTAMP
         WHERE revoked_subs.revoked_at < excluded.revoked_at",
        (user_hash.to_string(), revoked_at as i64),
    )
    .await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    // 下流の revoke_refresh_tokens_for_sub が同じ write_lock を取得するため、
    // ここで明示的に解放しないと自己デッドロックする。
    drop(_write_guard);

    // コミット後にメモリの失効閾値を更新する。DB 側が先に確定しているため、
    // メモリ更新が失敗しても再起動後は DB の閾値で失効が維持される。
    // DB の UPSERT と同じ単調性をメモリにも適用する（unban_user と同契約）。
    // 古い閾値で上書きすると /auth/refresh が iat を小さく採番し、
    // 発行直後の新 JWT が失効する。
    {
        // メモリ更新失敗は DB 閾値が正本のため警告へ格下げし、
        // 下流の未使用リフレッシュトークン消費を必ず実行する（back-channel と同契約）。
        match state.revoked_subs_before.lock() {
            Ok(mut before) => {
                let entry = before.entry(user_hash.to_string()).or_insert(0);
                *entry = (*entry).max(revoked_at);
            }
            Err(_) => tracing::warn!(
                "revoked_subs_before cache is poisoned; DB threshold remains authoritative"
            ),
        }
    }
    // 失効前に発行された未使用リフレッシュトークンを消費し、refresh からの
    // 迂回（iat = 閾値+1 の JWT 発行）を防ぐ。DB 側の失効が先に確定しているため、
    // 中途失敗で JWT が有効なまま残る窓を縮める。
    // BAN / UNBAN 監査は同一 tx でコミット済み。トークン消費失敗は警告＋カウンタへ
    // 格下げし、再試行で監査行が重複するのを防ぐ（DB 閾値は生きているため迂回不可）。
    if let Err(error) = oidc::revoke_refresh_tokens_for_sub(&state, user_hash).await {
        state
            .metrics
            .token_cleanup_failures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::warn!("post-revocation refresh token cleanup failed: {error}");
    }
    Ok(Json(true))
}

/// 誤BANの回復。異議申立て後の運用判断として記録する。
pub async fn unban_user(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(user_hash): Path<String>,
    Json(body): Json<ModerationActionRequest>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    let reason = validated_moderation_reason(&body.reason)?;
    let user_hash = user_hash.trim();
    if user_hash.is_empty() {
        return Err(AppError::BadRequest("Invalid user hash".to_string()));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM users WHERE user_hash = ?", [user_hash])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    drop(rows);
    let unbanned = tx
        .execute(
            "UPDATE users SET is_banned = FALSE, banned_at = NULL, ban_until = NULL
             WHERE user_hash = ? AND is_banned = TRUE",
            [user_hash],
        )
        .await?;
    // BAN 由来の失効閾値を削除すると、BAN 以前に発行された JWT（iat <= 旧閾値）が
    // UNBAN を境に復活してしまう。閾値は削除せず、sub epoch を現在時刻へ進めて
    // 旧 JWT を失効のままにする。back-channel logout 由来の閾値も同じ行で保持され、
    // MAX により後退させない。refresh は revoked_subs の存在を理由に拒否され続け、
    // 再認証が新しい iat で閾値を上書きしたときだけセッションが復活する（再ログイン必須）。
    // 既に UNBAN 済み（users UPDATE が 0 行）なら完全な冪等成功とする。
    // 閾値を前進させると再認証済みの有効セッション（iat > 旧閾値）が再送で
    // 失効するため、users 更新・監査・閾値のすべてを変更しない。
    if unbanned == 0 {
        tx.commit().await?;
        return Ok(Json(true));
    }
    // DB を正本として users 更新と同じ tx で確定する。
    let epoch = chrono::Utc::now().timestamp();
    let updated = tx
        .execute(
            "UPDATE revoked_subs SET revoked_at = MAX(revoked_at, ?), updated_at = CURRENT_TIMESTAMP WHERE sub = ?",
            libsql::params![epoch, user_hash.to_string()],
        )
        .await?;
    if updated == 0 {
        // users.is_banned=TRUE なのに revoked_subs 行が無いデータでは UPDATE が
        // 0 件になり、旧 JWT が UNBAN を境に復活してしまう。同じ tx 内で
        // 閾値行を作成し、DB 正本の失効を維持する。
        tx.execute(
            "INSERT INTO revoked_subs (sub, revoked_at) VALUES (?, ?)",
            (user_hash.to_string(), epoch),
        )
        .await?;
    }
    record_governance_action(&tx, "UNBAN", user_hash, &claims.sub, reason, None).await?;
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    // DB コミットが先に確定した後に positive-only キャッシュも同じ epoch へ更新する。
    // より新しい閾値が並行して登録されていた場合は上書きしない。
    // DB コミットが正本。ban_user と同じく poison は警告へ格下げし、
    // コミット済みの UNBAN を 500 にしない（再試行で監査行が重複するのを防ぐ）。
    match state.revoked_subs_before.lock() {
        Ok(mut revoked_subs) => {
            let cached = revoked_subs
                .entry(user_hash.to_string())
                .or_insert(epoch as usize);
            *cached = std::cmp::max(*cached, epoch as usize);
        }
        Err(_) => tracing::warn!(
            "revoked_subs_before cache is poisoned; DB threshold remains authoritative"
        ),
    }
    Ok(Json(true))
}

/// ADR-0004 §8: 実際の Pinata ピン解除は手動で行う。ここでは解除判断と理由を記録する。
/// オンチェーン・他ゲートウェイからの削除は保証しない。
pub async fn record_unpin(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(cid): Path<String>,
    Json(body): Json<ModerationActionRequest>,
) -> Result<Json<bool>, AppError> {
    require_moderation_operator(&state, &claims.sub).await?;
    let reason = validated_moderation_reason(&body.reason)?;
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;
    let mut rows = tx
        .query("SELECT 1 FROM contents WHERE cid = ?", [cid.clone()])
        .await?;
    if rows.next().await?.is_none() {
        return Err(AppError::NotFound);
    }
    drop(rows);
    // 再送冪等性: 同一 (action,target,actor) の直近レコードが 60 秒以内なら監査を追加しない。
    // BAN/UNBAN と同じ再送セマンティクスを UNPIN にも適用し、unpins 集計の過大計上を防ぐ。
    let mut dup = tx
        .query(
            "SELECT 1 FROM governance_audit_log
             WHERE action = 'UNPIN' AND target = ? AND actor_hash = ?
               AND created_at >= datetime('now', '-60 seconds') LIMIT 1",
            (cid.clone(), claims.sub.clone()),
        )
        .await?;
    let already_recorded = dup.next().await?.is_some();
    drop(dup);
    if !already_recorded {
        record_governance_action(&tx, "UNPIN", &cid, &claims.sub, reason, None).await?;
    }
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;
    Ok(Json(true))
}

/// モデレーション投票の署名対象メッセージ（旧 v1 形式）。
/// 互換性のため残すが、`mod_vote` は v2 のみ受理するためこの形式では投票できない。
#[deprecated(
    note = "v1 vote messages are no longer accepted by mod_vote; use moderation_vote_message_v2"
)]
pub fn moderation_vote_message(report_id: i64, result: &str) -> String {
    json!({"report_id": report_id, "result": result}).to_string()
}

/// モデレーション投票の署名対象メッセージ（v2）。
/// ドメイン分離子と投票者ハッシュを含め、同じ公開鍵で署名したアップロード署名
/// など他プロトコルの署名を投票へ転用（クロスプロトコル再生）できないようにする。
pub fn moderation_vote_message_v2(report_id: i64, result: &str, juror_hash: &str) -> String {
    json!({
        "domain": "moderation-vote-v2",
        "report_id": report_id,
        "result": result,
        "juror_hash": juror_hash
    })
    .to_string()
}

pub async fn mod_vote(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Json(vote): Json<Vote>,
) -> Result<Json<bool>, AppError> {
    if vote.report_id <= 0 || !matches!(vote.result.as_str(), "Approve" | "Reject") {
        return Err(AppError::BadRequest("Invalid vote".to_string()));
    }
    // 0. Security check: Token sub must match juror_hash
    if claims.sub != vote.juror_hash {
        return Err(AppError::Unauthorized("Token sub mismatch".to_string()));
    }
    // ADR-0004: BAN 済み利用者は投票資格を持たない。
    ensure_user_not_banned(&state.db, &claims.sub).await?;

    // 1. Verify Signature (Auditability)
    // v2 のみ受理する。旧形式の署名や他プロトコル由来の署名はここで拒否される。
    let message = moderation_vote_message_v2(vote.report_id, &vote.result, &vote.juror_hash);

    // 空署名は長さ検証前にモックとして受理されないよう明示的に拒否する。
    if vote.signature.is_empty() {
        return Err(AppError::BadRequest("Signature is empty".to_string()));
    }
    let mock_sig = state.allow_mock_auth && is_mock_signature(&vote.signature);

    if !mock_sig
        && !verify_user_signature(
            &state,
            &vote.juror_hash,
            message.as_bytes(),
            &vote.signature,
        )
        .await?
    {
        return Err(AppError::Unauthorized(
            "Invalid digital signature".to_string(),
        ));
    }

    let (_write_guard, tx) = begin_write_tx(&state.db).await?;

    // BAN 原子化: 事前 ensure_user_not_banned から write tx 取得の間に BAN が
    // コミットされても votes / signatures を記録しない。write_lock 保持下で
    // auth_verify と同一述語で再読し、有効 BAN なら 403 で拒否する
    // （tx は drop でロールバック）。集計側の BAN 除外は既存どおり維持する。
    let mut ban_rows = tx
        .query(
            "SELECT 1 FROM users
             WHERE user_hash = ?
               AND is_banned = TRUE
               AND (ban_until IS NULL OR ban_until > datetime('now'))",
            [vote.juror_hash.clone()],
        )
        .await?;
    if ban_rows.next().await?.is_some() {
        drop(ban_rows);
        drop(tx);
        drop(_write_guard);
        return Err(AppError::Forbidden("User is banned".to_string()));
    }
    drop(ban_rows);

    // Report must exist, still be under review, and be inside its voting
    // window. Votes on concluded or expired reports are rejected so that a
    // re-tally can never flip an already-decided status.
    let mut report_rows = tx
        .query(
            "SELECT c.status, c.owner_hash,
                    CASE WHEN datetime('now') >= COALESCE(r.deadline_at, datetime(r.created_at, '+7 days'))
                         THEN 1 ELSE 0 END AS expired
             FROM reports r
             JOIN contents c ON r.target_cid = c.cid
             WHERE r.report_id = ?",
            [vote.report_id],
        )
        .await?;
    let (target_status, owner_hash, expired) = match report_rows.next().await? {
        Some(row) => {
            let status: String = row.get(0)?;
            let owner_hash: Option<String> = row.get(1)?;
            let expired: i64 = row.get(2)?;
            (status, owner_hash, expired)
        }
        None => return Err(AppError::NotFound),
    };
    // ADR-0013 P4 item9: 1 行読取後にカーソルを閉じてから後続の書き込みへ進む。
    drop(report_rows);
    if target_status != "Reported" {
        return Err(AppError::BadRequest(
            "Report is already concluded".to_string(),
        ));
    }
    if expired == 1 {
        return Err(AppError::BadRequest("Voting period has ended".to_string()));
    }
    // ADR-0004: 対象コンテンツの投稿者は投票できない。
    if owner_hash.as_deref() == Some(vote.juror_hash.as_str()) {
        return Err(AppError::BadRequest(
            "Content owner cannot vote".to_string(),
        ));
    }

    let mut existing_vote = tx
        .query(
            "SELECT 1 FROM votes WHERE report_id = ? AND voter_hash = ? LIMIT 1",
            (vote.report_id, vote.juror_hash.clone()),
        )
        .await?;
    let already_voted = existing_vote.next().await?.is_some();
    drop(existing_vote);
    if already_voted {
        return Err(AppError::BadRequest("Juror has already voted".to_string()));
    }

    // 2. Insert vote record
    tx.execute(
        "INSERT INTO votes (report_id, voter_hash, vote_result) VALUES (?, ?, ?)",
        [
            vote.report_id.to_string(),
            vote.juror_hash.clone(),
            vote.result,
        ],
    )
    .await
    .map_err(|e| AppError::Internal(format!("DB Insert failed: {}", e)))?;

    // 3. Insert signature for auditability
    tx.execute(
        "INSERT INTO signatures (target_id, signer_hash, signature_blob, algorithm) VALUES (?, ?, ?, ?)",
        (format!("vote:{}", vote.report_id), vote.juror_hash, vote.signature, "JPKI-RSASSA-PKCS1-v1_5")
    ).await
        .map_err(|e| AppError::Internal(format!("Signature Insert failed: {}", e)))?;

    // 4. Trigger consensus processing
    process_report_conclusion(&tx, vote.report_id).await?;

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;

    Ok(Json(true))
}
