use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifyResponse {
    pub authorized: bool,
    pub user_hash: Option<String>,
    pub token: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Oid4vpRequest {
    pub(crate) nonce: String,
    #[allow(dead_code)]
    presentation_definition_uri: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContentMeta {
    pub cid: String,
    pub checksum: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub status: String,
    pub price: i64,
    /// 以下は後方互換のため、旧サーバーのレスポンスでも空値として受け取る。
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// お気に入り状態。旧サーバーのレスポンスでも false として受け取る。
    #[serde(default)]
    pub is_favorite: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transaction {
    pub tx_id: i64,
    pub created_at: String,
    pub sender_hash: String,
    pub receiver_hash: String,
    pub amount: i64,
    pub tx_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditLog {
    pub log_id: i64,
    pub old_status: Option<String>,
    pub new_status: String,
    pub changed_by: String,
    pub reason: Option<String>,
    pub created_at: String,
    pub entry_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub report_id: i64,
    pub target_cid: String,
    pub reason: String,
    pub created_at: String,
    pub status: String,
}

/// `GET /mod/stats` の合計値。サーバー側の共通インターフェースに合わせる。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ModerationStatsTotals {
    #[serde(default)]
    pub reports: i64,
    #[serde(default)]
    pub concluded: i64,
    #[serde(default)]
    pub approved: i64,
    #[serde(default)]
    pub rejected: i64,
    #[serde(default)]
    pub quorum_not_met: i64,
    #[serde(default)]
    pub bans: i64,
    #[serde(default)]
    pub unbans: i64,
    #[serde(default)]
    pub unpins: i64,
}

/// 月次集計の1行（`month` は "YYYY-MM"）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ModerationStatsMonthly {
    #[serde(default)]
    pub month: String,
    #[serde(default)]
    pub reports: i64,
    #[serde(default)]
    pub concluded: i64,
    #[serde(default)]
    pub approved: i64,
    #[serde(default)]
    pub rejected: i64,
    #[serde(default)]
    pub bans: i64,
    #[serde(default)]
    pub unbans: i64,
    #[serde(default)]
    pub unpins: i64,
}

/// `GET /mod/stats` レスポンス（運用者限定の認証内集計）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ModerationStats {
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub totals: ModerationStatsTotals,
    #[serde(default)]
    pub monthly: Vec<ModerationStatsMonthly>,
}

/// `GET /mod/stats/public` の合計値（ADR-0008 段階2の公開ホワイトリスト）。
///
/// `bans` / `unbans` / `unpins` は公開しないため型に存在しない。
/// 全フィールドに `#[serde(default)]` を付けて旧サーバー互換を保つ。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PublicModerationStatsTotals {
    #[serde(default)]
    pub reports: i64,
    #[serde(default)]
    pub concluded: i64,
    #[serde(default)]
    pub approved: i64,
    #[serde(default)]
    pub rejected: i64,
    #[serde(default)]
    pub quorum_not_met: i64,
}

/// `GET /mod/stats/public` の月次集計の1行（`month` は "YYYY-MM"）。
///
/// `quorum_not_met` は totals のみに存在するため月次には含めない。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PublicModerationStatsMonthly {
    #[serde(default)]
    pub month: String,
    #[serde(default)]
    pub reports: i64,
    #[serde(default)]
    pub concluded: i64,
    #[serde(default)]
    pub approved: i64,
    #[serde(default)]
    pub rejected: i64,
}

/// `GET /mod/stats/public` レスポンス（認証済み利用者向けの公開集計）。
///
/// 機微情報（CID / reason / `user_hash`）は型に存在しない。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PublicModerationStats {
    #[serde(default)]
    pub generated_at: String,
    /// ADR-0013 P4: サーバー時刻（欠落時空文字で端末時刻へフォールバック）。
    #[serde(default)]
    pub server_now: String,
    #[serde(default)]
    pub totals: PublicModerationStatsTotals,
    #[serde(default)]
    pub monthly: Vec<PublicModerationStatsMonthly>,
}

/// `GET /me/export` レスポンス（R5-04: 自分のデータをエクスポート）。
///
/// サーバー側の共通インターフェースと厳密に同じフィールドを持つ。
/// 画面には件数しか出さないため配列要素は `serde_json::Value` で十分。
/// 全フィールドに `#[serde(default)]` を付け、旧サーバーのレスポンスや
/// フィールド追加前の形式でも受け取れるようにする。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DataExport {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub sub: String,
    #[serde(default)]
    pub users: Vec<serde_json::Value>,
    #[serde(default)]
    pub contents: Vec<serde_json::Value>,
    #[serde(default)]
    pub favorites: Vec<serde_json::Value>,
    #[serde(default)]
    pub transactions: Vec<serde_json::Value>,
    #[serde(default)]
    pub signatures: Vec<serde_json::Value>,
    #[serde(default)]
    pub content_audit_log: Vec<serde_json::Value>,
    #[serde(default)]
    pub reports: Vec<serde_json::Value>,
    #[serde(default)]
    pub votes: Vec<serde_json::Value>,
    #[serde(default)]
    pub payment_orders: Vec<serde_json::Value>,
    #[serde(default)]
    pub governance_audit_log: Vec<serde_json::Value>,
    #[serde(default)]
    pub refresh_tokens: Vec<serde_json::Value>,
    #[serde(default)]
    pub revoked_subs: Vec<serde_json::Value>,
}

impl DataExport {
    /// 画面に出すのは件数だけなので、個別のレコード内容は一切使わない。
    pub(crate) fn record_count(&self) -> usize {
        self.users.len()
            + self.contents.len()
            + self.favorites.len()
            + self.transactions.len()
            + self.signatures.len()
            + self.content_audit_log.len()
            + self.reports.len()
            + self.votes.len()
            + self.payment_orders.len()
            + self.governance_audit_log.len()
            + self.refresh_tokens.len()
            + self.revoked_subs.len()
    }
}
