use serde::{Deserialize, Serialize};

use crate::*;

#[derive(Serialize, Deserialize)]
pub struct Oid4vpRequest {
    pub nonce: String,
    pub presentation_definition_uri: String,
}

#[derive(Serialize, Deserialize)]
pub struct VerifyRequest {
    pub presentation_token: String,
    /// 開発用モック認証で `/auth/login` が発行した nonce。単回消費。
    #[serde(default)]
    pub nonce: Option<String>,
    pub public_key_der: Option<Vec<u8>>,
    /// VC から取得した生年月日 (YYYY-MM-DD)
    pub birth_date: Option<String>,
    /// ISO 3166-1 alpha-2 国コード
    pub country_code: Option<String>,
    /// 所有証明（PoP）。省略時は従来どおり検証せず受理する（opt-in）。
    /// 結線は開発用モック経路のみで、実証明書経路には適用しない。
    /// `ProofOfPossession` は Deserialize のみのため、Serialize ではスキップする
    /// （デシリアライズは `default` で従来 JSON と互換）。
    #[serde(default, skip_serializing)]
    pub proof_of_possession: Option<jpki::ProofOfPossession>,
    /// DEC-01: 署名付き年齢属性（mock 認証時のみ受理）。
    /// 自己申告の `birth_date` / `country_code` は信頼属性として扱わない。
    #[serde(default, skip_serializing)]
    pub verified_claims: Option<verified_age::VerifiedAgeClaims>,
}

#[derive(Serialize, Deserialize)]
pub struct VerifyResponse {
    pub authorized: bool,
    pub user_hash: Option<String>,
    pub token: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ContentMeta {
    pub cid: String,
    pub checksum: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub status: String,
    pub price: i64,
    /// 既存行は migration 011 の既定値により空文字列になる。
    pub title: String,
    pub description: String,
    /// DB ではカンマ区切りの TEXT。API では文字列配列として返す。
    pub tags: Vec<String>,
    /// 一覧取得時に、現在のユーザーがお気に入り登録しているかを設定する。
    /// 旧 JSON にこの項目が無い場合は serde の既定値 false として読む。
    #[serde(default)]
    pub is_favorite: bool,
}

#[derive(Serialize, Deserialize)]
pub struct TransactionResponse {
    pub tx_id: i64,
    pub cid: String,
    pub sender_hash: String,
    pub receiver_hash: String,
    pub amount: i64,
    pub tx_hash: String,
    pub created_at: String,
}

// Governance structures
#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub report_id: i64,
    pub target_cid: String,
    pub reason: String,
    pub status: String, // 'Pending', 'Approved', 'Rejected'
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Vote {
    pub report_id: i64,
    pub juror_hash: String,
    pub result: String, // 'Approve', 'Reject'
    pub signature: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
pub struct AuditLogResponse {
    pub log_id: i64,
    pub cid: String,
    pub old_status: Option<String>,
    pub new_status: String,
    pub changed_by: String,
    pub reason: Option<String>,
    pub created_at: String,
    pub entry_hash: String,
}
