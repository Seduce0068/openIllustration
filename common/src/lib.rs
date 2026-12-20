pub mod age;
mod audit;
mod cid;
pub mod env;
pub mod instance_lock;

pub use audit::*;
pub use cid::is_valid_cid;

#[cfg(feature = "audit")]
use rsa::sha2::Sha256 as RsaSha256;
#[cfg(feature = "audit")]
use rsa::{Pkcs1v15Sign, PublicKey, pkcs8::DecodePublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 任意メタデータ・通報理由の上限（文字数ではなく UTF-8 バイト数）。
/// サーバー (`validate_content_metadata` / `mod_report`) とクライアントの送信前ゲートで共有する。
pub const MAX_CONTENT_TITLE_BYTES: usize = 200;
pub const MAX_CONTENT_DESCRIPTION_BYTES: usize = 2000;
pub const MAX_CONTENT_TAG_BYTES: usize = 50;
pub const MAX_CONTENT_TAGS: usize = 10;
pub const MAX_REPORT_REASON_BYTES: usize = 2000;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Claims {
    pub sub: String,
    pub exp: usize,
    /// セッション識別子。既存トークンとの互換のため省略可能。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
    /// 発行時刻（Unix秒）。既存トークンとの互換のため省略可能。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iat: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct User {
    pub user_hash: String,
    pub public_key_der: Option<Vec<u8>>,
    pub is_banned: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum ForensicError {
    #[error("Checksum mismatch")]
    ChecksumMismatch,
    #[error("Invalid signature: {0}")]
    InvalidSignature(String),
    #[error("Crypto error: {0}")]
    Crypto(String),
}

pub fn verify_checksum(data: &[u8], expected_checksum: &str) -> bool {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let result = hasher.finalize();
    hex::encode(result) == expected_checksum
}

/// PKCS#1 v1.5 署名の受付長（RSA 2048〜4096 bit）。
#[cfg(feature = "audit")]
const MIN_RSA_SIGNATURE_LEN: usize = 256;
#[cfg(feature = "audit")]
const MAX_RSA_SIGNATURE_LEN: usize = 512;
/// 公開鍵 DER の受付上限（2 KiB）。RSA 4096 bit の SPKI でも十分に収まる。
#[cfg(feature = "audit")]
const MAX_PUBLIC_KEY_DER_LEN: usize = 2 * 1024;

#[cfg(feature = "audit")]
pub fn verify_rsa_signature(
    public_key_der: &[u8],
    data: &[u8],
    signature: &[u8],
) -> Result<(), ForensicError> {
    // 既存の不正 DER テストが Crypto("Invalid public key") を期待するため、
    // DER の長さ検査とパースを署名長ガードより先に行う。
    if public_key_der.len() > MAX_PUBLIC_KEY_DER_LEN {
        return Err(ForensicError::Crypto(format!(
            "Invalid public key: DER length {} exceeds {} bytes",
            public_key_der.len(),
            MAX_PUBLIC_KEY_DER_LEN
        )));
    }
    let public_key = PublicKey::from_public_key_der(public_key_der)
        .map_err(|e| ForensicError::Crypto(format!("Invalid public key: {}", e)))?;

    if !(MIN_RSA_SIGNATURE_LEN..=MAX_RSA_SIGNATURE_LEN).contains(&signature.len()) {
        return Err(ForensicError::InvalidSignature(format!(
            "signature length must be {MIN_RSA_SIGNATURE_LEN}..={MAX_RSA_SIGNATURE_LEN} bytes, got {}",
            signature.len()
        )));
    }

    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();

    public_key
        .verify(Pkcs1v15Sign::new::<RsaSha256>(), &digest, signature)
        .map_err(|e| ForensicError::InvalidSignature(e.to_string()))
}

#[cfg(all(test, feature = "audit"))]
mod tests;
