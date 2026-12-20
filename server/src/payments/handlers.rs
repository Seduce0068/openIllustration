use crate::{AppError, AppState, AuthClaims, is_safe_cid};
use axum::{
    Json,
    extract::{Path, State},
};
use chrono::{DateTime, Duration, Utc};
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

use super::{
    BindWalletRequest, CreateOrderRequest, CreateOrderResponse, ORDER_TTL_MINUTES, PaymentOrder,
    STATUS_CONFIRMING, STATUS_DETECTED, STATUS_EXPIRED, STATUS_FAILED, STATUS_FINALIZED,
    STATUS_MISMATCH, STATUS_PENDING,
    crypto::{
        amount_jpy_from_wei, derivation_index_to_u32, derive_receiving_address,
        is_valid_eth_address, jpy_to_wei, normalize_address, parse_amount_wei,
        recover_ethereum_address, wallet_bind_message_v2,
    },
    is_allowed_chain, required_confirmations,
};

fn order_from_row(row: &libsql::Row) -> Result<PaymentOrder, AppError> {
    Ok(PaymentOrder {
        order_id: row.get(0)?,
        ppid: row.get(1)?,
        cid: row.get(2)?,
        chain_id: row.get(3)?,
        wallet_address: row.get(4)?,
        recipient_address: row.get(5)?,
        amount_wei: row.get(6)?,
        status: row.get(7)?,
        tx_hash: row.get(8)?,
        log_index: row.get(9)?,
        block_number: row.get(10)?,
        confirmations: row.get(11)?,
        expires_at: row.get(12)?,
        created_at: row.get(13)?,
    })
}

async fn load_order(
    state: &AppState,
    order_id: &str,
    ppid: &str,
) -> Result<PaymentOrder, AppError> {
    if Uuid::parse_str(order_id).is_err() {
        return Err(AppError::BadRequest("Invalid order id".to_string()));
    }

    let mut rows = state
        .db
        .query(
            "SELECT order_id, ppid, cid, chain_id, wallet_address, recipient_address,
                    amount_wei, status, tx_hash, log_index, block_number,
                    confirmations, expires_at, created_at
             FROM payment_orders WHERE order_id = ? AND ppid = ?",
            (order_id, ppid),
        )
        .await?;
    match rows.next().await? {
        Some(row) => order_from_row(&row),
        // 他人の注文を存在確認に使われないよう 404 に統一する。
        None => Err(AppError::NotFound),
    }
}

/// insert_payment_order の第1引数が `&libsql::Transaction` であることを型レベルで固定する。
/// シグネチャを `&Connection` に戻すと、FnOnce の境界では deref coercion が効かないため
/// この関数自体がコンパイルできなくなる（将来の `&state.db` 誤用を型で防ぐことの検証）。
#[cfg(test)]
#[allow(dead_code)]
fn assert_insert_payment_order_requires_transaction(tx: &libsql::Transaction) {
    fn accept_transaction<'a, F, Fut>(_f: F, _tx: &'a libsql::Transaction)
    where
        F: FnOnce(
            &'a libsql::Transaction,
            &'a str,
            &'a str,
            &'a str,
            i64,
            &'a str,
            &'a str,
            &'a str,
            &'a str,
            Option<i64>,
        ) -> Fut,
        Fut: std::future::Future<Output = Result<(), crate::AppError>>,
    {
    }
    accept_transaction(insert_payment_order, tx);
}

/// payment_orders へ 1 行挿入する。
/// 呼び出し元の書き込みトランザクション（`&libsql::Transaction`）に渡し、
/// HD 分岐・固定アドレス分岐のどちらも同じ write_lock 経路で INSERT する。
#[allow(clippy::too_many_arguments)]
async fn insert_payment_order(
    db: &libsql::Transaction,
    order_id: &str,
    ppid: &str,
    cid: &str,
    chain_id: i64,
    wallet_address: &str,
    recipient_address: &str,
    amount_wei: &str,
    expires_at: &str,
    derivation_index: Option<i64>,
) -> Result<(), AppError> {
    db.execute(
        "INSERT INTO payment_orders
            (order_id, ppid, cid, chain_id, wallet_address, recipient_address,
             amount_wei, status, expires_at, derivation_index)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (
            order_id,
            ppid,
            cid,
            chain_id,
            wallet_address,
            recipient_address,
            amount_wei,
            STATUS_PENDING,
            expires_at,
            derivation_index,
        ),
    )
    .await?;
    Ok(())
}

/// 書き込み tx 内で contents の価格・状態を再検証する。
/// create_order の事前検証と INSERT の間で status / price が変わる TOCTOU を塞ぎ、
/// 検証と payment_orders INSERT を同一 tx に載せる。エラー文言は事前検証と同じ。
async fn ensure_orderable_content_in_tx(
    tx: &libsql::Transaction,
    cid: &str,
    amount_jpy: u64,
) -> Result<(), AppError> {
    let mut rows = tx
        .query(
            "SELECT COALESCE(price, 0) AS price, status FROM contents WHERE cid = ?",
            [cid.to_string()],
        )
        .await?;
    let (content_price, content_status): (i64, String) = match rows.next().await? {
        Some(row) => (row.get(0)?, row.get(1)?),
        None => return Err(AppError::NotFound),
    };
    if content_status != "Approved" {
        return Err(AppError::BadRequest(
            "Content is not available for purchase".to_string(),
        ));
    }
    if content_price <= 0 || content_price as u64 != amount_jpy {
        return Err(AppError::BadRequest(
            "amount_jpy must match the content price".to_string(),
        ));
    }
    Ok(())
}

pub async fn create_order(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Json(payload): Json<CreateOrderRequest>,
) -> Result<Json<CreateOrderResponse>, AppError> {
    if !is_safe_cid(&payload.cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }
    // 提示価格と支払額を照合する。存在しない/レビュー中のコンテンツは注文できない。
    // これは早期 400 応答と index 消費防止のための事前検証であり、INSERT と同一 tx
    // 内でも ensure_orderable_content_in_tx で再検証して TOCTOU を塞ぐ。
    let mut content_rows = state
        .db
        .query(
            "SELECT COALESCE(price, 0) AS price, status FROM contents WHERE cid = ?",
            [payload.cid.clone()],
        )
        .await?;
    let (content_price, content_status): (i64, String) = match content_rows.next().await? {
        Some(row) => (row.get(0)?, row.get(1)?),
        None => return Err(AppError::NotFound),
    };
    drop(content_rows);

    if content_status != "Approved" {
        return Err(AppError::BadRequest(
            "Content is not available for purchase".to_string(),
        ));
    }
    if content_price <= 0 || content_price as u64 != payload.amount_jpy {
        return Err(AppError::BadRequest(
            "amount_jpy must match the content price".to_string(),
        ));
    }

    // index 採番の前に全入力を検証し、無駄な index 消費を防ぐ（R1-26）。
    if !is_allowed_chain(payload.chain_id) {
        return Err(AppError::BadRequest("unsupported chain".to_string()));
    }
    if !is_valid_eth_address(&payload.wallet_address) {
        return Err(AppError::BadRequest(
            "wallet_address must be a 0x-prefixed 20-byte address".to_string(),
        ));
    }
    let amount_wei = jpy_to_wei(payload.amount_jpy)?;

    let order_id = Uuid::new_v4().to_string();
    let expires_at = (Utc::now() + Duration::minutes(ORDER_TTL_MINUTES)).to_rfc3339();
    let wallet_address = normalize_address(&payload.wallet_address);

    if let Some(xpub) = &state.payment_receiving_xpub {
        // 採番・アドレス派生・INSERT を 1 つの書き込みトランザクションで行う。
        // ライトロックが同一プロセスの並行注文を直列化し、UNIQUE(derivation_index) が
        // それをすり抜けた場合の受取アドレス再利用も拒否する。
        let (_write_guard, tx) = crate::begin_write_tx(&state.db).await?;
        // 価格・status の検証を INSERT と同じ tx 内で再確認する。
        ensure_orderable_content_in_tx(&tx, &payload.cid, payload.amount_jpy).await?;
        let index: i64 = {
            let mut rows = tx
                .query(
                    "SELECT COALESCE(MAX(derivation_index), -1) + 1 FROM payment_orders",
                    (),
                )
                .await?;
            match rows.next().await? {
                Some(row) => row.get(0)?,
                None => 0,
            }
        };
        let recipient_address = derive_receiving_address(xpub, derivation_index_to_u32(index)?)?;
        insert_payment_order(
            &tx,
            &order_id,
            &claims.sub,
            &payload.cid,
            payload.chain_id,
            &wallet_address,
            &recipient_address,
            &amount_wei,
            &expires_at,
            Some(index),
        )
        .await?;
        // 失敗時は `?` で早期リターンし、tx の drop でロールバックする（既存パターン）。
        tx.commit().await?;

        Ok(Json(CreateOrderResponse {
            order_id,
            chain_id: payload.chain_id,
            recipient_address,
            amount_wei,
            expires_at,
        }))
    } else if let Some(address) = &state.payment_receiving_address {
        // 固定アドレス分岐も HD 分岐と同じ書き込みトランザクション（write_lock）経由で INSERT する。
        // derivation_index は NULL のまま従前どおり。
        let recipient_address = normalize_address(address);
        let (_write_guard, tx) = crate::begin_write_tx(&state.db).await?;
        // HD 分岐と同じく、検証と INSERT を同じ tx 内で行う。
        ensure_orderable_content_in_tx(&tx, &payload.cid, payload.amount_jpy).await?;
        insert_payment_order(
            &tx,
            &order_id,
            &claims.sub,
            &payload.cid,
            payload.chain_id,
            &wallet_address,
            &recipient_address,
            &amount_wei,
            &expires_at,
            None,
        )
        .await?;
        tx.commit().await?;

        Ok(Json(CreateOrderResponse {
            order_id,
            chain_id: payload.chain_id,
            recipient_address,
            amount_wei,
            expires_at,
        }))
    } else {
        Err(AppError::NotImplemented(
            "JPYC receiving address is not configured".to_string(),
        ))
    }
}

pub async fn get_order(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(order_id): Path<String>,
) -> Result<Json<PaymentOrder>, AppError> {
    Ok(Json(load_order(&state, &order_id, &claims.sub).await?))
}

/// 期限切れ判定。RFC3339 文字列を時刻としてパースして比較する。
/// 小数秒の桁数（chrono の `AutoSi` は 0/3/6/9 桁）や `Z` / `+HH:MM` の表記差で
/// 辞書順が逆転しても誤判定しないよう、`oidc::refresh_token_expired` と同じ方式を取る。
/// パース失敗は fail-closed（期限切れ扱い）。`expires_at == now` の境界も期限切れとする
/// 既存契約を維持するため比較は `<=` のまま。
/// テストから境界値を直接渡せるよう、時刻取得と比較を分離している。
pub(crate) fn is_order_expired(expires_at: &str, now: &str) -> bool {
    match (
        DateTime::parse_from_rfc3339(expires_at),
        DateTime::parse_from_rfc3339(now),
    ) {
        (Ok(expires_at), Ok(now)) => expires_at.with_timezone(&Utc) <= now.with_timezone(&Utc),
        // 不正な値を「まだ有効」と扱うと期限切れ注文の決済を通してしまうため fail-closed。
        _ => true,
    }
}

/// 期限切れなら EXPIRED へ更新する（更新系エンドポイント共通）。
/// 更新は呼び出し元の書き込みトランザクション内で行い、コミットは呼び出し元が行う。
/// 期限切れで更新した場合は `true` を返す。呼び出し側はコミット後に既存どおり
/// `AppError::BadRequest("order has expired")`（400）を返す。
/// `expires_at` は呼び出し側が読み取った値を渡す（初回は注文読み込み時、
/// 検証後の再判定ではトランザクション内の最新値）。
async fn reject_if_expired(
    tx: &libsql::Transaction,
    order_id: &str,
    expires_at: &str,
) -> Result<bool, AppError> {
    if is_order_expired(expires_at, &chrono::Utc::now().to_rfc3339()) {
        tx.execute(
            // MISMATCH は確定済みの不一致判定なので EXPIRED で上書きしない。
            "UPDATE payment_orders SET status = ? WHERE order_id = ? AND status NOT IN (?, ?, ?)",
            (
                STATUS_EXPIRED,
                order_id,
                STATUS_FINALIZED,
                STATUS_EXPIRED,
                STATUS_MISMATCH,
            ),
        )
        .await?;
        // MISMATCH は確定済みの不一致判定なので期限切れ扱いにしない。
        let mut mismatch_rows = tx
            .query(
                "SELECT 1 FROM payment_orders WHERE order_id = ? AND status = ?",
                (order_id, STATUS_MISMATCH),
            )
            .await?;
        let is_mismatch = mismatch_rows.next().await?.is_some();
        drop(mismatch_rows);
        return Ok(!is_mismatch);
    }
    Ok(false)
}

pub async fn bind_wallet(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(order_id): Path<String>,
    Json(payload): Json<BindWalletRequest>,
) -> Result<Json<bool>, AppError> {
    let order = load_order(&state, &order_id, &claims.sub).await?;
    if order.status == STATUS_EXPIRED || order.status == STATUS_FAILED {
        return Err(AppError::BadRequest(
            "order is no longer verifiable".to_string(),
        ));
    }
    // 期限切れ判定と status 確認は write_lock を取得したトランザクション内で行う。
    // 期限切れなら更新をコミットしてから 400 を返す（旧挙動を維持）。
    let (_write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    // tx 外で読んだ order の status / expires_at は古い可能性があるため、
    // 同じ tx 内で最新値を読み直す（verify_order の期限再判定と同じ契約）。
    let (current_status, current_expires_at) = {
        let mut rows = tx
            .query(
                "SELECT status, expires_at FROM payment_orders WHERE order_id = ?",
                [order.order_id.as_str()],
            )
            .await?;
        match rows.next().await? {
            Some(row) => (row.get::<String>(0)?, row.get::<String>(1)?),
            None => (order.status.clone(), order.expires_at.clone()),
        }
    };
    if reject_if_expired(&tx, &order.order_id, &current_expires_at).await? {
        tx.commit().await?;
        return Err(AppError::BadRequest("order has expired".to_string()));
    }
    if current_status != STATUS_PENDING {
        // 競合時は verify_order の CAS と同じ 409・固定文言で拒否する。
        return Err(AppError::Conflict(
            "order status changed during wallet binding".to_string(),
        ));
    }

    // 盲署名を防ぐため、注文IDだけでなく送金先・金額・チェーンも署名対象に含める。
    let amount_jpy = amount_jpy_from_wei(&order.amount_wei)?;
    let message = wallet_bind_message_v2(
        &order.order_id,
        order.chain_id,
        &order.wallet_address,
        &order.recipient_address,
        amount_jpy,
    );
    let recovered = recover_ethereum_address(message.as_bytes(), &payload.signature)?;
    if normalize_address(&recovered) != normalize_address(&order.wallet_address) {
        return Err(AppError::Unauthorized(
            "signature does not match the order wallet".to_string(),
        ));
    }

    // 所有証明を DB へ記録する。再起動後も verify の必須条件として残る。
    // status = 'PENDING' を CAS 条件にし、0 件更新なら成功応答しない。
    // 期限再判定で取得したトランザクションをそのまま使い、一括でコミットする。
    let update = tx
        .execute(
            "UPDATE payment_orders
             SET wallet_bound = 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE order_id = ? AND status = 'PENDING'",
            [order.order_id.as_str()],
        )
        .await?;
    if tx.changes() != 1 {
        return Err(AppError::Conflict(
            "order status changed during wallet binding".to_string(),
        ));
    }
    debug_assert_eq!(update, 1);
    tx.commit().await?;

    Ok(Json(true))
}

/// ウォレット所有証明が記録済みか。未記録なら決済検証を許可しない。
async fn is_wallet_bound(db: &libsql::Connection, order_id: &str) -> Result<bool, AppError> {
    let mut rows = db
        .query(
            "SELECT wallet_bound FROM payment_orders WHERE order_id = ?",
            [order_id],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(row.get::<i64>(0)? != 0),
        None => Err(AppError::NotFound),
    }
}

/// `payment_orders(chain_id, tx_hash, log_index)` の UNIQUE 違反だけを同一送金の再利用として扱う。
///
/// ローカル DB の `SqliteFailure` 第1引数は extended SQLite コードで、
/// UNIQUE 違反は `SQLITE_CONSTRAINT_UNIQUE` (2067) となる。リモート DB (Hrana) の
/// `RemoteSqliteFailure` は第1引数が基本コード (19)、第2引数が extended コードなので
/// 両方を見る。メッセージ文字列は UNIQUE 判定のフォールバックには使わず、
/// コードが UNIQUE のときだけ違反カラム名を検査して対象インデックスかを確定する
/// （メッセージは判定以外へ渡さず、クライアントへは返さない）。
pub(super) fn is_unique_constraint_violation(error: &libsql::Error) -> bool {
    const SQLITE_CONSTRAINT_UNIQUE: i32 = 2067;
    const UNIQUE_COLUMNS: [&str; 3] = [
        "payment_orders.chain_id",
        "payment_orders.tx_hash",
        "payment_orders.log_index",
    ];
    let message = match error {
        libsql::Error::SqliteFailure(code, message) if *code == SQLITE_CONSTRAINT_UNIQUE => {
            message.as_str()
        }
        libsql::Error::RemoteSqliteFailure(code, extended_code, message)
            if *code == SQLITE_CONSTRAINT_UNIQUE || *extended_code == SQLITE_CONSTRAINT_UNIQUE =>
        {
            message.as_str()
        }
        _ => return false,
    };
    let Some(columns) = message.strip_prefix("UNIQUE constraint failed:") else {
        return false;
    };
    let violated: Vec<&str> = columns.split(',').map(str::trim).collect();
    violated.len() == UNIQUE_COLUMNS.len()
        && UNIQUE_COLUMNS
            .iter()
            .all(|column| violated.contains(column))
}

pub async fn verify_order(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(order_id): Path<String>,
) -> Result<Json<PaymentOrder>, AppError> {
    let order = load_order(&state, &order_id, &claims.sub).await?;
    if order.status == STATUS_FINALIZED {
        return Ok(Json(order));
    }
    if order.status == STATUS_EXPIRED || order.status == STATUS_FAILED {
        return Err(AppError::BadRequest(
            "order is no longer verifiable".to_string(),
        ));
    }
    // status が PENDING のまま expires_at を過ぎた注文も期限切れとして扱う。
    // EXPIRED 更新は write_lock を取得したトランザクション内で行い、期限切れなら
    // コミットしてから 400 を返す（旧挙動を維持）。期限切れでなければ書き込みが
    // ないため tx の drop でロールバックし、以降の検証 I/O の前にはロックを解放する。
    {
        let (_write_guard, tx) = crate::begin_write_tx(&state.db).await?;
        if reject_if_expired(&tx, &order.order_id, &order.expires_at).await? {
            tx.commit().await?;
            return Err(AppError::BadRequest("order has expired".to_string()));
        }
    }

    // 所有証明の記録が無い注文は検証を許可しない（再起動後も維持される）。
    if !is_wallet_bound(&state.db, &order.order_id).await? {
        return Err(AppError::BadRequest(
            "wallet ownership is not bound for this order".to_string(),
        ));
    }

    let verifier = state.payment_verifier.clone().ok_or_else(|| {
        AppError::NotImplemented("chain verification is not configured".to_string())
    })?;
    let verification = verifier.verify(&order).await?;

    // 検証（非同期 I/O）の間に現在時刻が期限を過ぎた、あるいは expires_at が
    // 書き換えられた場合は、読み取った古い status を期待する CAS で FINALIZED へ
    // 進ませない。最新の expires_at を tx 内で読み直して再判定し、期限切れなら
    // EXPIRED 更新をコミットして 400 を返す。期限前ならこの tx をそのまま
    // 不一致判定と CAS 更新へ使う（ロックと BEGIN を再取得しない）。
    let (_write_guard, tx) = crate::begin_write_tx(&state.db).await?;
    let current_expires_at = {
        let mut rows = tx
            .query(
                "SELECT expires_at FROM payment_orders WHERE order_id = ?",
                [order.order_id.as_str()],
            )
            .await?;
        match rows.next().await? {
            Some(row) => row.get::<String>(0)?,
            None => order.expires_at.clone(),
        }
    };
    if reject_if_expired(&tx, &order.order_id, &current_expires_at).await? {
        tx.commit().await?;
        return Err(AppError::BadRequest("order has expired".to_string()));
    }

    // amount_wei は文字列で保存されるため、先頭ゼロなどの表記差で誤判定しないよう
    // 両側を u128 としてパースして数値比較する。パース失敗は Internal（fail-closed）。
    let verified_wei = parse_amount_wei(&verification.amount_wei, "transfer")?;
    let order_wei = parse_amount_wei(&order.amount_wei, "order")?;

    if verification.chain_id != order.chain_id
        || normalize_address(&verification.from) != order.wallet_address
        || normalize_address(&verification.to) != order.recipient_address
        || verified_wei != order_wei
    {
        // 不一致マーキングも CAS 対象。検証中に status が外部書き換えされていた場合は
        // 0 件更新ならロールバックして 400 を返さず、他 CAS と同様に 409 で拒否する。
        let mismatch_update = tx
            .execute(
                "UPDATE payment_orders SET status = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE order_id = ? AND status = ? AND status <> ?",
                (
                    STATUS_MISMATCH,
                    order_id.clone(),
                    order.status.clone(),
                    STATUS_FINALIZED,
                ),
            )
            .await?;
        if tx.changes() != 1 {
            return Err(AppError::Conflict(
                "order status changed during mismatch marking".into(),
            ));
        }
        debug_assert_eq!(mismatch_update, 1);
        tx.commit().await?;
        return Err(AppError::BadRequest(
            "transfer does not match the order".to_string(),
        ));
    }

    let next_status = if verification.confirmations >= required_confirmations(order.chain_id) {
        STATUS_FINALIZED
    } else {
        STATUS_CONFIRMING
    };

    // 検証（非同期 I/O）の間に状態が変わっていないことを CAS で担保する。
    // 期限再判定で取得した書き込みロックと tx を引き続き使い、
    // 同一プロセス内の並行 verify を直列化する。
    let update = tx
        .execute(
            "UPDATE payment_orders
             SET status = ?, tx_hash = ?, log_index = ?, block_number = ?,
                 confirmations = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE order_id = ? AND status = ? AND status <> ? AND status <> 'MISMATCH'",
            (
                STATUS_DETECTED,
                verification.tx_hash.clone(),
                verification.log_index,
                verification.block_number,
                verification.confirmations,
                order_id.clone(),
                order.status.clone(),
                STATUS_FINALIZED,
            ),
        )
        .await;

    if let Err(error) = update {
        // UNIQUE(chain_id, tx_hash, log_index) 違反だけを同一送金の再利用として 400 にする。
        // デッドロック・一時障害・容量不足などの DB エラーを「再利用」と誤報告せず、
        // Internal (500) として伝播させる。詳細は既定のマスク処理に任せる。
        if is_unique_constraint_violation(&error) {
            // DB エラー本文は detailed ログや Internal 経路のマスク処理へ任せ、
            // ここでは固定文言のみを出す（詳細の二重露出を避ける）。
            warn!("payment verification rejected: duplicate transaction");
            return Err(AppError::BadRequest(
                "transaction is already used by another order".to_string(),
            ));
        }
        return Err(AppError::Internal(format!(
            "payment verification update failed: {}",
            error
        )));
    }
    if tx.changes() != 1 {
        return Err(AppError::Conflict(
            "order status changed during verification".to_string(),
        ));
    }

    // 1 段目は読み取った status を CAS 条件に DETECTED へ書き換えるため、
    // CONFIRMING から始まった場合も一度 DETECTED に戻ってから次状態へ進む。
    // 確定済み(FINALIZED)へは 1 段目の `status <> FINALIZED` で既に除外され、
    // 2 段目は DETECTED を期待して next_status を書き込む。
    tx.execute(
        "UPDATE payment_orders
         SET status = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE order_id = ? AND status = ? AND status <> ? AND status <> 'MISMATCH'",
        (
            next_status,
            order_id.clone(),
            STATUS_DETECTED,
            STATUS_FINALIZED,
        ),
    )
    .await?;
    // 2 段目も CAS なので、他ノードが DETECTED を書き換えていた場合は
    // 0 件更新のまま成功応答しないようにする。
    if tx.changes() != 1 {
        return Err(AppError::Conflict(
            "order status changed during finalization".to_string(),
        ));
    }

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;

    Ok(Json(load_order(&state, &order_id, &claims.sub).await?))
}
