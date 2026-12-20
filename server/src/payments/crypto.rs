use crate::AppError;
use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use sha3::{Digest, Keccak256};

use super::{AmountJpy, JPYC_DECIMALS, MAX_ORDER_JPY};

/// 0x 形式の 20 バイトアドレスか。EIP-55 のチェックサムは表示用であり、
/// EVM のアドレスは大小文字を区別しないため、照合時は `normalize_address` で
/// 小文字化して比較する（チェックサム不一致は送金先の誤りにならない）。
pub fn is_valid_eth_address(address: &str) -> bool {
    let Some(hex) = address.strip_prefix("0x") else {
        return false;
    };
    // ゼロアドレスは回収不能な送金先なので受け付けない。
    hex.len() == 40 && hex.chars().all(|c| c.is_ascii_hexdigit()) && hex.bytes().any(|b| b != b'0')
}

pub fn normalize_address(address: &str) -> String {
    address.to_ascii_lowercase()
}

/// 注文IDのみを署名対象にする旧形式。
/// 金額・送金先・チェーンを確認できない盲署名リスクがあるため、
/// 新規の署名生成には `wallet_bind_message_v2` を使うこと。
#[deprecated(
    note = "use wallet_bind_message_v2 with chain_id, wallet_address, recipient_address and amount_jpy"
)]
// 旧クライアントが参照してもコンパイルできるよう API 互換のため残す。
#[allow(dead_code)]
pub fn wallet_bind_message(order_id: &str) -> String {
    format!("openIllustration payment order {order_id}")
}

/// ウォレット所有証明のメッセージ（v2）。
/// 署名者が送金先・金額・チェーンを確認できるよう、注文IDに加えて
/// chain_id / wallet_address / recipient_address / amount_jpy を含む。
/// アドレスは EVM の大小文字無視を前提に小文字化し、表示用チェックサムの
/// 違いで署名検証が失敗しないようにする。
pub fn wallet_bind_message_v2(
    order_id: &str,
    chain_id: i64,
    wallet_address: &str,
    recipient_address: &str,
    amount_jpy: AmountJpy,
) -> String {
    format!(
        "openIllustration payment order {order_id} chain {chain_id} wallet {} recipient {} amount_jpy {amount_jpy}",
        normalize_address(wallet_address),
        normalize_address(recipient_address),
    )
}

/// amount_wei の文字列表現を u128 へ正規化する。
/// 先頭ゼロなどの表記差は同じ値として扱うため、金額の比較は必ずこの値で行う。
/// 非数値や u128 の範囲超過（オーバーフロー）はデータ不整合として Internal を返す
/// （fail-closed）。DB の保存形式（文字列）は変更しない。
pub(super) fn parse_amount_wei(amount_wei: &str, source: &str) -> Result<u128, AppError> {
    amount_wei
        .parse::<u128>()
        .map_err(|_| AppError::Internal(format!("invalid amount_wei in {source}: {amount_wei}")))
}

/// DB に保存された amount_wei から円建て金額を導出する。
/// amount_wei は常に `jpy_to_wei` の 10^18 スケールで保存されるため、
/// 割り切れない値はデータ不整合として拒否する。
/// ゼロも `jpy_to_wei(0)` と同じく「注文金額は正」という契約に反するため拒否する。
pub fn amount_jpy_from_wei(amount_wei: &str) -> Result<AmountJpy, AppError> {
    let wei = parse_amount_wei(amount_wei, "order")?;
    let scale = 10u128
        .checked_pow(JPYC_DECIMALS)
        .ok_or_else(|| AppError::Internal("JPYC decimal scale overflow".to_string()))?;
    let jpy = wei
        .checked_div(scale)
        .filter(|jpy| jpy * scale == wei)
        .ok_or_else(|| {
            AppError::Internal(format!(
                "amount_wei is not a whole JPY amount: {amount_wei}"
            ))
        })?;
    if jpy == 0 {
        return Err(AppError::Internal("amount_wei is zero".to_string()));
    }
    AmountJpy::try_from(jpy)
        .map_err(|_| AppError::Internal(format!("amount_wei exceeds u64 JPY: {amount_wei}")))
}

/// 円建て金額を JPYC の最小単位（10^18）へ変換する。
/// DB の derivation_index (i64) を BIP44 用の u32 へ安全に変換する。
/// 境界を超える値は受取アドレスの再利用を防ぐため拒否する。
pub fn derivation_index_to_u32(index: i64) -> Result<u32, AppError> {
    // non-hardened パス m/44'/60'/0'/0/{index} では index を 0..2^31 に制限する。
    // 上限を超える値は受取アドレスの再利用を防ぐため拒否する（fail-closed）。
    if (0..(1i64 << 31)).contains(&index) {
        Ok(index as u32)
    } else {
        Err(AppError::Internal(format!(
            "derivation index {index} exceeds the supported maximum {}",
            (1u64 << 31) - 1
        )))
    }
}

pub fn jpy_to_wei(amount_jpy: AmountJpy) -> Result<String, AppError> {
    if amount_jpy == 0 || amount_jpy > MAX_ORDER_JPY {
        return Err(AppError::BadRequest(format!(
            "amount_jpy must be between 1 and {MAX_ORDER_JPY}"
        )));
    }
    let wei = u128::from(amount_jpy)
        .checked_mul(10u128.pow(JPYC_DECIMALS))
        .ok_or_else(|| AppError::BadRequest("amount is too large".to_string()))?;
    Ok(wei.to_string())
}

/// 旧変数 `PAYMENT_RECEIVING_XPRV` が設定されていた場合の起動拒否文言（値は含めない）。
pub const RECEIVING_XPUB_LEGACY_XPRV_ERROR: &str = "PAYMENT_RECEIVING_XPRV is set; the API server must not hold an xprv — set PAYMENT_RECEIVING_XPUB to an account-level xpub instead (fail-closed)";
/// `PAYMENT_RECEIVING_XPUB` に xprv が渡された場合の起動拒否文言（値は含めない）。
pub const RECEIVING_XPUB_CONTAINS_XPRV_ERROR: &str = "PAYMENT_RECEIVING_XPUB contains an xprv; the API server must not hold secret extended keys — set PAYMENT_RECEIVING_XPUB to an account-level xpub instead (fail-closed)";
/// `PAYMENT_RECEIVING_XPUB` が不正な場合の起動拒否文言（値は含めない）。
pub const RECEIVING_XPUB_INVALID_ERROR: &str =
    "PAYMENT_RECEIVING_XPUB is invalid; HD derivation requires an account-level xpub (fail-closed)";

/// 拡張秘密鍵（xprv / tprv / zprv 等）かを判定する。接頭辞ではなく
/// バージョン付き base58 として解釈できること自体を判定基準にする。
fn is_extended_private_key(value: &str) -> bool {
    use coins_bip32::xkeys::XPriv;

    XPriv::from_base58(value.trim()).is_ok()
}

/// アカウント階層の xpub から注文用の受取アドレスを BIP44 パスで派生する。
///
/// 受け付ける xpub は次階層のいずれか（depth は xpub 自身が保持する）:
/// - `m/44'/60'/0'`（depth 3）: 非 hardened の `0/{index}` を導く。
/// - `m/44'/60'/0'/0`（depth 4）: 非 hardened の `{index}` を導く。
///
/// いずれも最終パスは `m/44'/60'/0'/0/{index}` となり、移行前の xprv 導出と
/// 同一の Ethereum アドレスを返す。秘密拡張鍵（xprv）は受け付けず、
/// 上記以外の depth も拒否する（fail-closed）。入力値はエラー文言へ含めない。
pub fn derive_receiving_address(xpub: &str, index: u32) -> Result<String, AppError> {
    use coins_bip32::xkeys::{Parent, XPub};

    let xpub = xpub.trim();
    if is_extended_private_key(xpub) {
        return Err(AppError::Internal(
            "invalid receiving xpub: xprv is not accepted; the API server must not hold secret extended keys"
                .to_string(),
        ));
    }
    if index >= (1u32 << 31) {
        return Err(AppError::Internal(format!(
            "derivation index {index} exceeds the supported maximum {}",
            (1u64 << 31) - 1
        )));
    }
    let root: XPub = xpub
        .parse()
        .map_err(|e| AppError::Internal(format!("invalid receiving xpub: {e}")))?;
    let info: &coins_bip32::prelude::XKeyInfo = root.as_ref();
    let path = match info.depth {
        3 => format!("0/{index}"),
        4 => format!("{index}"),
        depth => {
            return Err(AppError::Internal(format!(
                "receiving xpub depth {depth} is not supported; expected account depth 3 (m/44'/60'/0') or 4 (m/44'/60'/0'/0)"
            )));
        }
    };
    let child = root
        .derive_path(path.as_str())
        .map_err(|e| AppError::Internal(format!("receiving address derivation failed: {e}")))?;
    let verifying_key: &VerifyingKey = child.as_ref();
    Ok(address_from_verifying_key(verifying_key))
}

/// 起動時に決済用 HD 派生設定を検証し、問題があれば固定文言の起動拒否理由を返す。
///
/// - 旧変数 `PAYMENT_RECEIVING_XPRV` に値（非 UTF-8 を含む）があれば常時拒否する。
/// - `PAYMENT_RECEIVING_XPUB` に xprv が渡された場合も拒否する。
/// - `PAYMENT_RECEIVING_XPUB` が設定済みで不正な場合（非 UTF-8 を含む）も拒否する。
/// - 空文字・空白のみは未設定として扱う。固定文言のみ返し、値は含めない。
pub fn receiving_xpub_startup_error(
    xpub_env: &common::env::EnvValue,
    legacy_xprv_env: &common::env::EnvValue,
) -> Option<&'static str> {
    let legacy_present = match legacy_xprv_env {
        common::env::EnvValue::Utf8(value) => !value.trim().is_empty(),
        common::env::EnvValue::NonUtf8 => true,
        common::env::EnvValue::Missing => false,
    };
    if legacy_present {
        return Some(RECEIVING_XPUB_LEGACY_XPRV_ERROR);
    }
    match xpub_env {
        common::env::EnvValue::Missing => None,
        common::env::EnvValue::NonUtf8 => Some(RECEIVING_XPUB_INVALID_ERROR),
        common::env::EnvValue::Utf8(value) => {
            let value = value.trim();
            if value.is_empty() {
                None
            } else if is_extended_private_key(value) {
                Some(RECEIVING_XPUB_CONTAINS_XPRV_ERROR)
            } else if derive_receiving_address(value, 0).is_err() {
                Some(RECEIVING_XPUB_INVALID_ERROR)
            } else {
                None
            }
        }
    }
}

/// EIP-191 `personal_sign` の署名から Ethereum アドレスを復元する。
pub fn recover_ethereum_address(message: &[u8], signature_hex: &str) -> Result<String, AppError> {
    // hex::decode の前に長さを検査し、巨大な入力をデコードしない。
    // 130 = 65 バイト（0x 無し） / 132 = 65 バイト（0x 付き）。
    if signature_hex.len() != 130 && signature_hex.len() != 132 {
        return Err(AppError::BadRequest(
            "signature hex must be 130 or 132 characters".to_string(),
        ));
    }
    let raw = signature_hex.strip_prefix("0x").unwrap_or(signature_hex);
    let signature =
        hex::decode(raw).map_err(|_| AppError::BadRequest("signature must be hex".to_string()))?;
    if signature.len() != 65 {
        return Err(AppError::BadRequest(
            "signature must be 65 bytes".to_string(),
        ));
    }

    let v = match signature[64] {
        0 | 1 => signature[64],
        27 | 28 => signature[64] - 27,
        _ => {
            return Err(AppError::BadRequest(
                "invalid signature recovery id".to_string(),
            ));
        }
    };
    let recovery_id = RecoveryId::from_byte(v)
        .ok_or_else(|| AppError::BadRequest("invalid recovery id".to_string()))?;
    let signature = Signature::from_slice(&signature[..64])
        .map_err(|_| AppError::BadRequest("invalid signature".to_string()))?;

    let mut hasher = Keccak256::new();
    hasher.update(format!("\x19Ethereum Signed Message:\n{}", message.len()).as_bytes());
    hasher.update(message);
    let digest = hasher.finalize();

    let key = VerifyingKey::recover_from_prehash(digest.as_slice(), &signature, recovery_id)
        .map_err(|_| AppError::Unauthorized("signature recovery failed".to_string()))?;
    Ok(address_from_verifying_key(&key))
}

pub fn address_from_verifying_key(key: &VerifyingKey) -> String {
    let point = key.to_sec1_point(false);
    let hash = Keccak256::digest(&point.as_bytes()[1..]);
    format!("0x{}", hex::encode(&hash[12..]))
}
