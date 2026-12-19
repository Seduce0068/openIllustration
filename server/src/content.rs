use axum::{
    Json,
    body::Body,
    extract::{Multipart, Path, Query, State},
    http::header,
    response::Response,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::warn;

use crate::*;

/// CID を URL パスへ埋め込む前の安全検査。
///
/// `common::is_valid_cid` による厳密形式検証（CIDv0: `Qm` + base58 44 文字、
/// CIDv1: `b` + base32lower の varint/version/codec/multihash/digest 検証）へ委譲する。
/// 許可される文字集合と全体長が固定されるため、`/`、`..`、`?`、`#` などの
/// パス・クエリ・フラグメント注入を試みる文字列は厳密形式検証に包含されて拒否される。
pub fn is_safe_cid(cid: &str) -> bool {
    common::is_valid_cid(cid)
}

pub async fn get_content(
    State(state): State<Arc<AppState>>,
    _claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Response, AppError> {
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }

    // 一覧と同じく Approve 済みのみ配信する。通報中（Reported）/却下（Rejected）は
    // CID を知っていても直接取得できないようにする（暫定非表示の実効化）。
    // 読取プール接続で読み、rows と checkout ガードをこのスコープで閉じて
    // 後続の IPFS I/O 中は接続を保持しない（書き込み接続とも競合しない）。
    let (expected_checksum, content_kind): (String, String) = {
        let read_guard = state.read_db.acquire().await?;
        let mut rows = read_guard
            .connection()
            .query(
                "SELECT checksum, type FROM contents WHERE cid = ? AND status = 'Approved'",
                [cid.clone()],
            )
            .await?;
        if let Some(row) = rows.next().await? {
            (row.get(0)?, row.get(1)?)
        } else {
            return Err(AppError::NotFound);
        }
    };

    // 保存済みのコンテンツ種別に応じた MIME を返す。
    let response_content_type = if content_kind == "Novel" {
        "text/markdown; charset=utf-8"
    } else {
        "image/jxl"
    };

    // ゲートウェイは設定順に試す。ネットワークエラー（接続失敗・タイムアウト）は
    // 各ゲートウェイを最大 ipfs_max_attempts 回まで再試行する。
    // 2xx 以外の HTTP 応答（3xx を含む）は次のゲートウェイへフェイルオーバーする。
    // HTTP クライアントは Policy::none() でリダイレクトを追従しないため、
    // 3xx の Location 先へは接続せず、3xx はエラーとして扱う。
    // サイズ超過・チェックサム不一致は即拒否する。
    // すべて失敗した場合は 500 を返し、部分的なデータを完全なコンテンツとして返さない。
    let mut last_error = String::new();

    if state.ipfs_gateways.is_empty() {
        last_error = "no IPFS gateways configured".to_string();
    }

    for gateway_template in &state.ipfs_gateways {
        let gateway_url = gateway_template.replace("{cid}", &cid);
        let mut response = None;
        for attempt in 1..=state.ipfs_max_attempts {
            match state
                .http_client
                .get(&gateway_url)
                .timeout(state.ipfs_timeout)
                .send()
                .await
            {
                Ok(res) => {
                    response = Some(res);
                    break;
                }
                Err(error) => {
                    last_error = format!(
                        "{}: {} (attempt {}/{})",
                        redact_url(&gateway_url),
                        describe_reqwest_error(&error),
                        attempt,
                        state.ipfs_max_attempts
                    );
                }
            }
        }
        let Some(mut response) = response else {
            continue;
        };
        if response.status().is_success() {
            const MAX_CONTENT_BYTES: usize = 10 * 1024 * 1024;
            if response
                .content_length()
                .is_some_and(|length| length > MAX_CONTENT_BYTES as u64)
            {
                return Err(AppError::BadRequest(
                    "IPFS content exceeds size limit".to_string(),
                ));
            }
            let mut bytes = Vec::new();
            // ストリーム途中の切断（chunk() のエラー）は即 500 とせず、接続エラーと
            // 同様に last_error へ記録して次のゲートウェイへフェイルオーバーする。
            let mut chunk_error = None;
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        if bytes.len().saturating_add(chunk.len()) > MAX_CONTENT_BYTES {
                            return Err(AppError::BadRequest(
                                "IPFS content exceeds size limit".to_string(),
                            ));
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        chunk_error = Some(describe_reqwest_error(&e));
                        break;
                    }
                }
            }
            if let Some(error) = chunk_error {
                last_error = format!(
                    "{}: Failed to read response body: {}",
                    redact_url(&gateway_url),
                    error
                );
                continue;
            }

            let actual_checksum = sha256_hex(&bytes[..]);
            if actual_checksum != expected_checksum {
                // 本文・チェックサム値は出さず、どの CID / ゲートウェイで
                // 不整合が起きたかだけを記録する（運用監視用）。
                warn!(
                    "IPFS integrity mismatch: cid={} gateway={}",
                    cid,
                    redact_url(&gateway_url)
                );
                return Err(AppError::BadGateway);
            }

            // 取得開始時に Approved を読んだ後も、IPFS I/O の間に mod_report で
            // Reported / Rejected へ更新される可能性がある。レスポンス組み立て直前に
            // 読取プールで status を再 SELECT して最新状態を確認する。
            // Approved でなければ古い判定で返さず 404。
            let current_status: Option<String> = {
                let read_guard = state.read_db.acquire().await?;
                let mut status_rows = read_guard
                    .connection()
                    .query("SELECT status FROM contents WHERE cid = ?", [cid.clone()])
                    .await?;
                if let Some(row) = status_rows.next().await? {
                    row.get::<Option<String>>(0)?
                } else {
                    None
                }
            };
            if current_status.as_deref() != Some("Approved") {
                return Err(AppError::NotFound);
            }

            return Response::builder()
                .header(header::CONTENT_TYPE, response_content_type)
                // ユーザー管理バイトの MIME スニッフィングを防ぐ（HTML として
                // 解釈されると XSS になり得る）。
                .header("X-Content-Type-Options", "nosniff")
                .header("X-Forensic-Checksum", expected_checksum)
                .body(Body::from(bytes))
                .map_err(|e| AppError::Internal(format!("Response build error: {}", e)));
        } else {
            // 3xx を含む 2xx 以外は次のゲートウェイへ切り替える。
            // リダイレクトは無効化済みなので Location 先へは接続しない。
            last_error = format!("{}: HTTP {}", redact_url(&gateway_url), response.status());
        }
    }

    Err(AppError::Internal(format!(
        "All IPFS gateways failed. Last error: {}",
        last_error
    )))
}

/// `GET /content` の省略可能なクエリ。`limit` / `offset` は生の文字列として受け、
/// 純粋関数 `parse_content_query` で安全側の既定値へ正規化する。
#[derive(Debug, Deserialize)]
pub struct ContentQuery {
    pub q: Option<String>,
    pub tag: Option<String>,
    #[serde(rename = "type")]
    pub content_type: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
    /// "1" / "true" のとき、本人のお気に入りのみを返す。
    pub favorite_only: Option<String>,
}

/// 正規化済みの検索条件。`limit` / `offset` は SQL のバインド値として使う整数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentFilter {
    pub q: Option<String>,
    pub tag: Option<String>,
    pub content_type: Option<String>,
    pub limit: i64,
    pub offset: i64,
    pub favorite_only: bool,
}

pub const DEFAULT_CONTENT_LIMIT: i64 = 50;
pub const MAX_CONTENT_LIMIT: i64 = 100;

/// `limit` / `offset` を安全側の既定値へ正規化する純粋関数。
/// 範囲外・非数値の `limit` は 400 にせず既定 50、負・非数値の `offset` は 0 とする。
pub fn parse_pagination(limit: Option<&str>, offset: Option<&str>) -> (i64, i64) {
    let limit = limit
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| (1..=MAX_CONTENT_LIMIT).contains(value))
        .unwrap_or(DEFAULT_CONTENT_LIMIT);
    let offset = offset
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value >= 0)
        .unwrap_or(0);
    (limit, offset)
}

/// 検索クエリを純粋に解析する。範囲外・非数値の `limit` は 400 にせず既定 50
/// （安全側）へフォールバックする。負・非数値の `offset` は 0 とする。
/// `type` は完全一致を保つため前後の空白を除去しない（未知の値は 0 件になる）。
pub fn parse_content_query(query: &ContentQuery) -> ContentFilter {
    let optional_text = |value: Option<&str>| -> Option<String> {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    };
    let (limit, offset) = parse_pagination(query.limit.as_deref(), query.offset.as_deref());
    // favorite_only は "1" / "true"（大文字小文字・前後空白を無視）だけを真とし、
    // それ以外は安全側の false（絞り込みなし）として扱う。
    let favorite_only = query
        .favorite_only
        .as_deref()
        .is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true"));
    ContentFilter {
        q: optional_text(query.q.as_deref()),
        tag: optional_text(query.tag.as_deref()),
        content_type: query
            .content_type
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(ToString::to_string),
        limit,
        offset,
        favorite_only,
    }
}

/// LIKE パターン内のワイルドカード（`%` / `_`）とエスケープ文字自身（`\`）を
/// リテラルとして扱う。SQL 側では必ず `ESCAPE '\'` と併用する。
pub fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '%' => escaped.push_str("\\%"),
            '_' => escaped.push_str("\\_"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// `GET /content` の SQL 文とバインド値を組み立てる純粋関数。
/// ユーザー入力は SQL 文へ一切埋め込まず、すべてバインドパラメータで渡す。
/// `viewer_sub` は is_favorite の判定と favorite_only の絞り込みにだけ使い、
/// ログやエラー応答へは出力しない。
pub fn build_content_query(
    filter: &ContentFilter,
    viewer_sub: &str,
) -> (String, Vec<libsql::Value>) {
    // JOIN するとお気に入りの重複行でページング件数が壊れるため、相関 EXISTS
    // で判定する（重複行を作らず、favorite_only のときだけ favorites を参照）。
    let mut sql = String::from(
        // price は外部データ取込等で NULL になり得る。一覧は i64 で返すため
        // COALESCE で 0（購入不可）に読み替え、エクスポート側の Option<i64> と
        // 経路を揃える。JOIN / WHERE / ORDER には影響しない。
        "SELECT cid, checksum, type, status, COALESCE(price, 0) AS price, title, description, tags, \
         EXISTS (SELECT 1 FROM favorites f WHERE f.cid = contents.cid AND f.user_hash = ?) AS is_favorite \
         FROM contents WHERE status = 'Approved'",
    );
    // SELECT 句のプレースホルダが先に来るため、閲覧者の sub を最初に積む。
    let mut params: Vec<libsql::Value> = vec![libsql::Value::Text(viewer_sub.to_string())];

    if let Some(q) = filter.q.as_deref() {
        sql.push_str(" AND (title LIKE ? ESCAPE '\\' OR description LIKE ? ESCAPE '\\')");
        let pattern = format!("%{}%", escape_like(q));
        params.push(libsql::Value::Text(pattern.clone()));
        params.push(libsql::Value::Text(pattern));
    }
    if let Some(tag) = filter.tag.as_deref() {
        // tags はカンマ区切り。先頭タグと、カンマに続くタグの前方一致を許す。
        sql.push_str(" AND (tags LIKE ? ESCAPE '\\' OR tags LIKE ? ESCAPE '\\')");
        let escaped = escape_like(tag);
        params.push(libsql::Value::Text(format!("{escaped}%")));
        params.push(libsql::Value::Text(format!("%,{escaped}%")));
    }
    if let Some(kind) = filter.content_type.as_deref() {
        sql.push_str(" AND type = ?");
        params.push(libsql::Value::Text(kind.to_string()));
    }
    if filter.favorite_only {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM favorites ff WHERE ff.cid = contents.cid AND ff.user_hash = ?)",
        );
        params.push(libsql::Value::Text(viewer_sub.to_string()));
    }
    sql.push_str(" ORDER BY created_at DESC LIMIT ? OFFSET ?");
    params.push(libsql::Value::Integer(filter.limit));
    params.push(libsql::Value::Integer(filter.offset));
    (sql, params)
}

/// 認証必須・Approved 限定・新着順は維持しつつ、省略可能な検索条件を適用する。
/// 各項目の is_favorite は閲覧者（Claims.sub）視点で設定する。
pub async fn list_contents(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Query(query): Query<ContentQuery>,
) -> Result<Json<Vec<ContentMeta>>, AppError> {
    let filter = parse_content_query(&query);
    let (sql, params) = build_content_query(&filter, &claims.sub);
    let mut rows = state.db.query(&sql, params).await?;

    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(ContentMeta {
            cid: row.get(0)?,
            checksum: row.get(1)?,
            content_type: row.get(2)?,
            status: row.get(3)?,
            price: row.get(4)?,
            title: row.get(5)?,
            description: row.get(6)?,
            tags: parse_tags_field(&row.get::<String>(7)?),
            is_favorite: row.get::<i64>(8)? != 0,
        });
    }
    Ok(Json(items))
}

/// お気に入り操作のレスポンス。ユーザー識別子は一切含めない。
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FavoriteResponse {
    pub is_favorite: bool,
}

/// お気に入りの追加 / 削除に共通する処理。
/// ユーザー識別は `Claims.sub` のみ。リクエスト本文やクエリの ID は受け取らない。
/// 既存行への再追加・未登録行の削除はどちらも成功として扱う（冪等）。
/// DB 由来のエラー詳細は sub を含み得るため、公開・ログ出力とも固定文言にする。
/// コンテンツの存在確認（`status = 'Approved'`）と INSERT / DELETE は同じ
/// write_lock 配下の tx で行い、確認後に状態が変わる競合を排除する。
pub(crate) async fn change_favorite(
    state: &Arc<AppState>,
    sub: &str,
    cid: &str,
    add: bool,
) -> Result<FavoriteResponse, AppError> {
    if !is_safe_cid(cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }
    // ロック取得・BEGIN・存在確認・書き込み・COMMIT を一つの tx に載せる。
    // ロック取得 / BEGIN / COMMIT が失敗しても DB 詳細を出さず固定文言で返す。
    let (_write_guard, tx) = begin_write_tx(&state.db)
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    let exists = {
        let mut rows = tx
            .query(
                "SELECT 1 FROM contents WHERE cid = ? AND status = 'Approved'",
                [cid.to_string()],
            )
            .await
            .map_err(|_| AppError::Internal("favorite lookup failed".to_string()))?;
        rows.next()
            .await
            .map_err(|_| AppError::Internal("favorite lookup failed".to_string()))?
            .is_some()
    };
    if !exists {
        // 存在しない / Approved でないコンテンツの有無を識別子で区別しない。
        return Err(AppError::NotFound);
    }
    if add {
        tx.execute(
            "INSERT OR IGNORE INTO favorites (user_hash, cid) VALUES (?, ?)",
            (sub.to_string(), cid.to_string()),
        )
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    } else {
        tx.execute(
            "DELETE FROM favorites WHERE user_hash = ? AND cid = ?",
            (sub.to_string(), cid.to_string()),
        )
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    }
    tx.commit()
        .await
        .map_err(|_| AppError::Internal("favorite update failed".to_string()))?;
    Ok(FavoriteResponse { is_favorite: add })
}

/// `POST /content/{cid}/favorite`: 認証済みユーザーが自分の sub でお気に入りを追加する。
pub async fn add_favorite(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<FavoriteResponse>, AppError> {
    Ok(Json(
        change_favorite(&state, &claims.sub, &cid, true).await?,
    ))
}

/// `DELETE /content/{cid}/favorite`: 認証済みユーザーが自分の sub のお気に入りを削除する。
pub async fn remove_favorite(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<FavoriteResponse>, AppError> {
    Ok(Json(
        change_favorite(&state, &claims.sub, &cid, false).await?,
    ))
}

/// 支援APIは無効化している。模擬支援記録はチェーン送金の検証を欠き支払証明に
/// ならないため、JPYC送金検証の実装まで常に 501 を返す。
/// 認証は維持し、未認証アクセスには従来どおり 401 を返す。
pub async fn support_creator(
    _claims: AuthClaims,
    Path(cid): Path<String>,
) -> Result<Json<String>, AppError> {
    if !is_safe_cid(&cid) {
        return Err(AppError::BadRequest("Invalid CID".to_string()));
    }
    Err(AppError::NotImplemented(
        "Support API is disabled until JPYC settlement is implemented".to_string(),
    ))
}

pub async fn update_content_status(
    tx: &libsql::Transaction,
    cid: &str,
    new_status: &str,
    changed_by: &str,
    reason: &str,
) -> Result<(), AppError> {
    // 1. Get current status and latest log hash for chaining
    let mut rows = tx
        .query("SELECT status FROM contents WHERE cid = ?", [cid])
        .await?;
    let old_status: String = if let Some(row) = rows.next().await? {
        row.get(0)?
    } else {
        return Err(AppError::NotFound);
    };
    // 1 行読んだ時点で Rows を明示的に解放してから tx.execute を発行する。
    // migration.rs と同じ read-then-write 順序に統一する。
    drop(rows);

    let mut log_rows = tx
        .query(
            "SELECT entry_hash FROM content_audit_log ORDER BY log_id DESC LIMIT 1",
            (),
        )
        .await?;
    let previous_log_hash = if let Some(row) = log_rows.next().await? {
        row.get(0)?
    } else {
        "GENESIS_HASH".to_string()
    };
    drop(log_rows);

    let entry = common::AuditLogEntry {
        log_id: None,
        cid: cid.to_string(),
        old_status: old_status.clone(),
        new_status: new_status.to_string(),
        changed_by: changed_by.to_string(),
        reason: reason.to_string(),
        previous_log_hash: previous_log_hash.clone(),
    };
    let entry_hash = entry.calculate_hash_v2();

    // 2. Perform updates
    tx.execute(
        "UPDATE contents SET status = ? WHERE cid = ?",
        [new_status, cid],
    )
    .await?;

    tx.execute(
        "INSERT INTO content_audit_log (cid, old_status, new_status, changed_by, reason, previous_log_hash, entry_hash) VALUES (?, ?, ?, ?, ?, ?, ?)",
        (cid, old_status, new_status, changed_by, reason, previous_log_hash, entry_hash),
    ).await?;

    Ok(())
}

/// base58btc エンコード。CIDv0 の生成に使う最小実装（外部依存なし）。
pub(crate) fn base58btc_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let leading_zeros = input.iter().take_while(|&&byte| byte == 0).count();
    let mut bytes = input.to_vec();
    let mut encoded = Vec::new();
    let mut start = leading_zeros;
    while start < bytes.len() {
        let mut carry = 0u32;
        for byte in &mut bytes[start..] {
            let value = carry * 256 + u32::from(*byte);
            *byte = (value / 58) as u8;
            carry = value % 58;
        }
        encoded.push(ALPHABET[carry as usize]);
        while start < bytes.len() && bytes[start] == 0 {
            start += 1;
        }
    }
    let mut result = String::with_capacity(encoded.len() + leading_zeros);
    for _ in 0..leading_zeros {
        result.push('1');
    }
    for byte in encoded.into_iter().rev() {
        result.push(byte as char);
    }
    result
}

/// 開発用モック: データの sha256 から厳密形式を満たす CIDv0 を生成する。
/// multihash = sha2-256(0x12) + 長さ 32(0x20) + digest 32 バイトを base58btc 化する。
/// 同じデータなら同じ CID、異なるデータなら異なる CID になる。
pub(crate) fn mock_cid_for_data(data: &[u8]) -> String {
    let digest = <sha2::Sha256 as sha2::Digest>::digest(data);
    let mut multihash = Vec::with_capacity(34);
    multihash.push(0x12);
    multihash.push(0x20);
    multihash.extend_from_slice(&digest[..]);
    base58btc_encode(&multihash)
}

/// Pinata レスポンスの `IpfsHash` を取り出し、CID 形式を厳密検証する。
/// 外部レスポンスは信頼できないため、`pin_to_ipfs` は必ずこの関数を通す。
pub(crate) fn cid_from_pinata_response(json: &serde_json::Value) -> Result<String, AppError> {
    let cid = json["IpfsHash"]
        .as_str()
        .ok_or_else(|| AppError::Internal("CID not found in Pinata response".to_string()))?;
    if !is_safe_cid(cid) {
        return Err(AppError::Internal(
            "invalid CID in Pinata response".to_string(),
        ));
    }
    Ok(cid.to_string())
}

/// Pinata `/pinning/pinFileToIPFS` レスポンス JSON の最大許容バイト数（64 KiB）。
pub(crate) const MAX_PINATA_RESPONSE_BYTES: usize = 64 * 1024;

/// 外部 Pinata HTTP レスポンスを有界サイズで読み取り JSON として解析する。
///
/// `Content-Length` 事前検査と `chunk()` ストリーミング上限の両方でガードし、
/// 過大レスポンスによるメモリ枯渇を防ぐ。
pub(crate) async fn read_pinata_json_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<serde_json::Value, &'static str> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err("response exceeds size limit");
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "failed to read response body")?
    {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err("response exceeds size limit");
        }
        bytes.extend_from_slice(&chunk);
    }

    serde_json::from_slice(&bytes).map_err(|_| "invalid JSON response")
}

pub async fn pin_to_ipfs(
    state: &AppState,
    data: Vec<u8>,
    filename: &str,
) -> Result<String, AppError> {
    // AppState に保持した起動時確定値だけを参照する（per-request の read_env は廃止）。
    // production_config_errors / doctor と同じ判定で、未設定・非 UTF-8・空白のみ・
    // モック値（前後空白付きを含む）は None として保存されているためモック経路へ流し、
    // 外部 Pinata API への送信を避ける（値はエコーしない）。
    let Some(pinata_jwt) = state.pinata_jwt.as_deref() else {
        return Ok(mock_cid_for_data(&data));
    };

    let form = reqwest::multipart::Form::new().part(
        "file",
        reqwest::multipart::Part::bytes(data).file_name(filename.to_string()),
    );

    let res = state
        .http_client
        .post("https://api.pinata.cloud/pinning/pinFileToIPFS")
        .bearer_auth(pinata_jwt)
        .multipart(form)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| {
            AppError::Internal(format!(
                "Pinata request failed: {}",
                describe_reqwest_error(&e)
            ))
        })?;

    if !res.status().is_success() {
        return Err(AppError::Internal(format!(
            "Pinata upload failed: {}",
            res.status()
        )));
    }

    // ADR-0013 P4: ピン作成成功後にレスポンス検証が失敗すると CID を取得できず
    // upload_content の補償ブロックへ到達しない。ここで孤立ピンを記録し、
    // 手動 cleanup の追跡可能性を確保する（生レスポンス・CID は出さない）。
    let json: serde_json::Value =
        match read_pinata_json_bounded(res, MAX_PINATA_RESPONSE_BYTES).await {
            Ok(json) => json,
            Err(_) => {
                state
                    .metrics
                    .unpin_compensation_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Err(AppError::Internal("Invalid Pinata response".to_string()));
            }
        };

    // 外部レスポンスの IpfsHash は保存前に厳密検証する（不正なら Internal）。
    match cid_from_pinata_response(&json) {
        Ok(cid) => Ok(cid),
        Err(_) => {
            state
                .metrics
                .unpin_compensation_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(AppError::Internal("Invalid Pinata CID".to_string()))
        }
    }
}

/// 実 Pinata へのピン留め後に DB 側の確定が失敗したときの補償。
/// ピンだけが外部に残る孤立を避けるため unpin を一度だけ試みる。
/// トークン値・レスポンス本文・CID はログへ出さず、失敗時は手動解除が必要な
/// 固定文言だけを記録する。アップロード側の元エラーは常にそのまま返す。
pub(crate) async fn compensate_unpin(state: &AppState, cid: &str) {
    // pin_to_ipfs と同じく AppState の起動時確定値だけを参照する（per-request read_env 廃止）。
    let Some(pinata_jwt) = state.pinata_jwt.as_deref() else {
        // モック経路では外部ピンを作っていないため解除不要。
        return;
    };
    // cid は pin_to_ipfs の厳密検証（is_safe_cid）を通した値だけが渡される。
    let url = format!("https://api.pinata.cloud/pinning/unpin/{cid}");
    match state
        .http_client
        .delete(url)
        .bearer_auth(pinata_jwt)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => {
            tracing::info!("Unpin compensation completed");
        }
        _ => {
            state
                .metrics
                .unpin_compensation_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("Unpin compensation failed; manual unpin is required");
        }
    }
}

pub async fn upload_content(
    State(state): State<Arc<AppState>>,
    claims: AuthClaims,
    mut multipart: Multipart,
) -> Result<Json<String>, AppError> {
    let mut data = None;
    let mut content_type = None;
    let mut owner_hash = None;
    let mut signature = None;
    // 価格は `contents.price`（SQLite INTEGER）と `Content::price` と同じ64bit整数で扱う。
    // 型を省略すると i32 にフォールバックし、文書化された整数値を不正として拒否する。
    let mut price: i64 = 0;
    let mut price_seen = false;
    // R5-01: 任意メタデータ。未指定時は空文字列として保存する。
    let mut title: Option<String> = None;
    let mut description: Option<String> = None;
    let mut tags: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("Multipart error: {}", e)))?
    {
        let name = field.name().unwrap_or_default().to_string();
        if !matches!(
            name.as_str(),
            "file" | "owner_hash" | "signature" | "price" | "title" | "description" | "tags"
        ) {
            return Err(AppError::BadRequest(format!("Unexpected field: {name}")));
        }
        match name.as_str() {
            "file" => {
                if data.is_some() {
                    return Err(AppError::BadRequest("Duplicate file field".to_string()));
                }
                content_type = field.content_type().map(|s| s.to_string());
                data = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::Internal(format!("Failed to read field: {}", e)))?,
                );
            }
            "owner_hash" => {
                if owner_hash.is_some() {
                    return Err(AppError::BadRequest(
                        "Duplicate owner_hash field".to_string(),
                    ));
                }
                owner_hash = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid owner_hash: {}", e)))?,
                );
            }
            "signature" => {
                if signature.is_some() {
                    return Err(AppError::BadRequest(
                        "Duplicate signature field".to_string(),
                    ));
                }
                signature = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid signature: {}", e)))?,
                );
            }
            "price" => {
                if price_seen {
                    return Err(AppError::BadRequest("Duplicate price field".to_string()));
                }
                price_seen = true;
                price = field
                    .text()
                    .await
                    .map_err(|e| AppError::BadRequest(format!("Invalid price: {e}")))?
                    .parse()
                    .map_err(|_| AppError::BadRequest("price must be an integer".to_string()))?;
                if price < 0 {
                    return Err(AppError::BadRequest(
                        "price must not be negative".to_string(),
                    ));
                }
                // 注文側の上限（MAX_ORDER_JPY）と揃え、注文不可能な価格の登録を防ぐ。
                if price > payments::MAX_ORDER_JPY as i64 {
                    return Err(AppError::BadRequest(format!(
                        "price must not exceed {}",
                        payments::MAX_ORDER_JPY
                    )));
                }
            }
            "title" => {
                if title.is_some() {
                    return Err(AppError::BadRequest("Duplicate title field".to_string()));
                }
                title = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid title: {}", e)))?,
                );
            }
            "description" => {
                if description.is_some() {
                    return Err(AppError::BadRequest(
                        "Duplicate description field".to_string(),
                    ));
                }
                description =
                    Some(field.text().await.map_err(|e| {
                        AppError::BadRequest(format!("Invalid description: {}", e))
                    })?);
            }
            "tags" => {
                if tags.is_some() {
                    return Err(AppError::BadRequest("Duplicate tags field".to_string()));
                }
                tags = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("Invalid tags: {}", e)))?,
                );
            }
            _ => {}
        }
    }

    let data = data.ok_or(AppError::BadRequest("Missing file".to_string()))?;
    let owner_hash = owner_hash.ok_or(AppError::BadRequest("Missing owner_hash".to_string()))?;
    let signature = signature.ok_or(AppError::BadRequest("Missing signature".to_string()))?;

    // 0. Security check: Token sub must match owner_hash
    if claims.sub != owner_hash {
        return Err(AppError::Unauthorized("Token sub mismatch".to_string()));
    }

    ensure_user_not_banned(&state.db, &owner_hash).await?;

    let content_kind = validate_upload_content_type(content_type.as_deref())?;
    validate_upload_content(content_kind, &data)?;

    // メタデータは外部へのピン留め前に検証し、超過時は無駄な IPFS 呼び出しを避ける。
    let title = title.unwrap_or_default();
    let description = description.unwrap_or_default();
    let parsed_tags = parse_tags_field(tags.as_deref().unwrap_or(""));
    validate_content_metadata(&title, &description, &parsed_tags)?;
    let stored_tags = parsed_tags.join(",");

    // 1. Verify Signature (dev mock: 256-byte all-zero signature when ALLOW_MOCK_AUTH)
    if signature.is_empty() {
        return Err(AppError::BadRequest("Signature is empty".to_string()));
    }
    let mock_sig = state.allow_mock_auth && is_mock_signature(&signature);
    if !mock_sig && !verify_user_signature(&state, &owner_hash, &data, &signature).await? {
        return Err(AppError::Unauthorized(
            "Invalid digital signature".to_string(),
        ));
    }

    let checksum = sha256_hex(&data[..]);

    // 2. Pin to IPFS with a filename that matches the declared kind
    let filename = if content_kind == "Novel" {
        "upload.md"
    } else {
        "upload.jxl"
    };
    let cid = pin_to_ipfs(&state, data.to_vec(), filename).await?;

    // DB 側の確定が失敗したら外部に残ったピンを解除する。補償の成否にかかわらず
    // 元のエラーを返し、DB 未確定（＝アップロード失敗）を正とする。
    let result: Result<Json<String>, AppError> = async {
        let (_write_guard, tx) = begin_write_tx(&state.db).await?;

        // BAN 原子化: 事前 ensure_user_not_banned から pin_to_ipfs（最大30秒の外部 I/O）
        // の間に BAN がコミットされても contents / signatures を登録しない。
        // write_lock を保持した tx 内で auth_verify と同一述語で再読し、有効 BAN なら
        // 403 で拒否する（tx は drop でロールバック）。ピン留め済みの失敗なので
        // 補償は呼び出し側の compensate_unpin が必ず通す。
        let mut ban_rows = tx
            .query(
                "SELECT 1 FROM users
                 WHERE user_hash = ?
                   AND is_banned = TRUE
                   AND (ban_until IS NULL OR ban_until > datetime('now'))",
                [owner_hash.clone()],
            )
            .await?;
        if ban_rows.next().await?.is_some() {
            drop(ban_rows);
            return Err(AppError::Forbidden("User is banned".to_string()));
        }
        drop(ban_rows);

        // The same bytes resolve to the same CID and contents is keyed by CID,
        // so a re-upload would otherwise surface as a primary-key 500.
        let mut existing = tx
            .query("SELECT 1 FROM contents WHERE cid = ?", [cid.clone()])
            .await?;
        let already_exists = existing.next().await?.is_some();
        drop(existing);
        if already_exists {
            return Err(AppError::ContentAlreadyExists);
        }

        tx.execute(
            "INSERT INTO contents (cid, type, owner_hash, checksum, price, title, description, tags)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            (
                cid.clone(),
                content_kind.to_string(),
                owner_hash.clone(),
                checksum,
                price,
                title,
                description,
                stored_tags,
            ),
        )
        .await
        .map_err(|e| AppError::Internal(format!("DB Insert failed: {}", e)))?;

        tx.execute(
            "INSERT INTO signatures (target_id, signer_hash, signature_blob, algorithm) VALUES (?, ?, ?, ?)",
            (cid.clone(), owner_hash, signature.to_vec(), "JPKI-RSASSA-PKCS1-v1_5")
        ).await
            .map_err(|e| AppError::Internal(format!("Signature Insert failed: {}", e)))?;

        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("Transaction commit failed: {}", e)))?;

        Ok(Json(cid.clone()))
    }
    .await;
    // 既存CIDによる「Content already exists」は新規ピンを作っていないため、
    // 補償 unpin を走らせると登録済みの正当なピンまで解除してしまう。
    // この場合のみ補償をスキップする（値・CID はログへ出さない）。
    let skip_compensation = matches!(&result, Err(AppError::ContentAlreadyExists));
    if result.is_err() && !skip_compensation {
        compensate_unpin(&state, &cid).await;
    }
    result
}

#[cfg(test)]
mod pinata_response_tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_one_shot_http(raw_response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(&raw_response).await;
                let _ = stream.shutdown().await;
            }
        });
        format!("http://{addr}/pin")
    }

    #[tokio::test]
    async fn read_pinata_json_bounded_accepts_valid_json_within_limit() {
        let body = r#"{"IpfsHash":"QmTestHash123"}"#;
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let url = spawn_one_shot_http(raw.into_bytes()).await;
        let client = build_http_client(Duration::from_secs(5)).expect("http client");
        let response = client.get(url).send().await.expect("send request");
        let json = read_pinata_json_bounded(response, body.len())
            .await
            .expect("exact-limit JSON should succeed");
        assert_eq!(json["IpfsHash"], "QmTestHash123");
    }

    #[tokio::test]
    async fn read_pinata_json_bounded_rejects_oversized_content_length() {
        let body = format!(r#"{{"IpfsHash":"{}"}}"#, "a".repeat(128));
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let url = spawn_one_shot_http(raw.into_bytes()).await;
        let client = build_http_client(Duration::from_secs(5)).expect("http client");
        let response = client.get(url).send().await.expect("send request");
        let err = read_pinata_json_bounded(response, 64)
            .await
            .expect_err("oversized Content-Length should be rejected");
        assert_eq!(err, "response exceeds size limit");
    }

    #[tokio::test]
    async fn read_pinata_json_bounded_rejects_oversized_chunked_body() {
        let payload = format!(r#"{{"IpfsHash":"{}"}}"#, "b".repeat(128));
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            payload.len(),
            payload
        );
        let url = spawn_one_shot_http(raw.into_bytes()).await;
        let client = build_http_client(Duration::from_secs(5)).expect("http client");
        let response = client.get(url).send().await.expect("send request");
        let err = read_pinata_json_bounded(response, 64)
            .await
            .expect_err("oversized chunked body should be rejected");
        assert_eq!(err, "response exceeds size limit");
    }
}
