//! JPYC payment orders and settlement verification (ADR-0003).

use crate::AppError;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

mod crypto;
mod handlers;

#[cfg(test)]
mod tests;

#[allow(deprecated, unused_imports)]
pub use crypto::wallet_bind_message;
#[cfg(test)]
pub use crypto::{
    RECEIVING_XPUB_CONTAINS_XPRV_ERROR, RECEIVING_XPUB_INVALID_ERROR,
    RECEIVING_XPUB_LEGACY_XPRV_ERROR, address_from_verifying_key, amount_jpy_from_wei,
    derivation_index_to_u32, jpy_to_wei, normalize_address, recover_ethereum_address,
    wallet_bind_message_v2,
};
pub use crypto::{derive_receiving_address, is_valid_eth_address, receiving_xpub_startup_error};
#[cfg(test)]
pub(crate) use handlers::is_order_expired;
pub use handlers::{bind_wallet, create_order, get_order, verify_order};

/// 注文の有効期限（分）。ADR-0003 の既定値。
pub const ORDER_TTL_MINUTES: i64 = 30;
/// JPYC の小数桁。コントラクトの `decimals()` と一致することを本番で確認する。
pub const JPYC_DECIMALS: u32 = 18;
/// 1回の注文上限（円）。ADR-0003 の既定値。
/// 価格は日本円の整数（1〜`MAX_ORDER_JPY`）。
/// チェーン上の送金額は wei（10^18 スケール）で別途保持し、混同しない。
pub type AmountJpy = u64;

pub const MAX_ORDER_JPY: AmountJpy = 1_000_000;

pub const STATUS_PENDING: &str = "PENDING";
pub const STATUS_DETECTED: &str = "DETECTED";
pub const STATUS_CONFIRMING: &str = "CONFIRMING";
pub const STATUS_FINALIZED: &str = "FINALIZED";
pub const STATUS_FAILED: &str = "FAILED";
pub const STATUS_MISMATCH: &str = "MISMATCH";
pub const STATUS_EXPIRED: &str = "EXPIRED";

/// 対応チェーンとJPYCプロキシコントラクト（4チェーン共通）。
pub const ALLOWED_CHAINS: [(i64, &str); 4] = [
    (1, "0xe7c3d8c9a439fede00d2600032d5db0be71c3c29"),
    (137, "0xe7c3d8c9a439fede00d2600032d5db0be71c3c29"),
    (43114, "0xe7c3d8c9a439fede00d2600032d5db0be71c3c29"),
    (8217, "0xe7c3d8c9a439fede00d2600032d5db0be71c3c29"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentOrder {
    pub order_id: String,
    pub ppid: String,
    pub cid: Option<String>,
    pub chain_id: i64,
    pub wallet_address: String,
    pub recipient_address: String,
    pub amount_wei: String,
    pub status: String,
    pub tx_hash: Option<String>,
    pub log_index: Option<i64>,
    pub block_number: Option<i64>,
    pub confirmations: i64,
    pub expires_at: String,
    pub created_at: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateOrderRequest {
    /// 購入対象のコンテンツ CID。提示価格と amount_jpy を照合する。
    pub cid: String,
    pub chain_id: i64,
    pub wallet_address: String,
    /// 日本円建ての金額。1〜1,000,000。
    pub amount_jpy: AmountJpy,
}

#[derive(Debug, Serialize)]
pub struct CreateOrderResponse {
    pub order_id: String,
    pub chain_id: i64,
    pub recipient_address: String,
    pub amount_wei: String,
    pub expires_at: String,
}

#[derive(Debug, Deserialize)]
pub struct BindWalletRequest {
    /// 65 バイトの Ethereum 署名（0x 任意）。
    pub signature: String,
}

#[derive(Debug, Clone)]
pub struct PaymentVerification {
    pub chain_id: i64,
    pub tx_hash: String,
    pub log_index: i64,
    pub block_number: i64,
    pub confirmations: i64,
    pub from: String,
    pub to: String,
    pub amount_wei: String,
}

/// チェーンRPCから送金を取得する境界。テストではモックを注入する。
#[async_trait]
pub trait PaymentVerifier: Send + Sync {
    async fn verify(&self, order: &PaymentOrder) -> Result<PaymentVerification, AppError>;
}

pub fn is_allowed_chain(chain_id: i64) -> bool {
    ALLOWED_CHAINS
        .iter()
        .any(|(allowed, _)| *allowed == chain_id)
}

pub fn required_confirmations(chain_id: i64) -> i64 {
    match chain_id {
        1 => 32,
        43114 => 12,
        137 => 256,
        8217 => 12,
        _ => i64::MAX,
    }
}
