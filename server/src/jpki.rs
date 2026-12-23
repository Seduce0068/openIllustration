use crate::AppError;
use base64::Engine;
use rsa::pkcs8::DecodePublicKey;
use rsa::sha2::Sha256;
use serde::Deserialize;
use x509_parser::{prelude::*, public_key::PublicKey};

/// JPKI リーフに許す RSA 公開鍵の鍵長範囲（ビット）。
/// 下限は NIST SP 800-57 の 112 bit 強度を満たす 2048 bit、上限は DoS 防止のため 8192 bit とする。
const JPKI_RSA_MIN_KEY_BITS: usize = 2048;
const JPKI_RSA_MAX_KEY_BITS: usize = 8192;

/// 提示トークン（JSON envelope 全体）の受付上限。64 KiB 超は解析前に拒否する。
const MAX_PRESENTATION_TOKEN_LEN: usize = 64 * 1024;
/// envelope の certificate / verifiableCredential 文字列の上限（base64 デコード前）。
const MAX_CERT_ENVELOPE_LEN: usize = 64 * 1024;
/// デコード後の X.509 証明書 DER の上限（X.509 パース前）。
const MAX_CERT_DER_LEN: usize = 16 * 1024;

/// 解析済み公開鍵が JPKI の鍵ポリシーを満たすかを判定する。
/// 非 RSA（EC / DSA 等）と RSA 2048 bit 未満または 8192 bit 超は拒否する。
fn public_key_meets_policy(key: &PublicKey<'_>) -> bool {
    match key {
        PublicKey::RSA(rsa) => {
            (JPKI_RSA_MIN_KEY_BITS..=JPKI_RSA_MAX_KEY_BITS).contains(&rsa.key_size())
        }
        _ => false,
    }
}

/// JPKI ルート CA（信頼アンカー）証明書。
///
/// 設定値 `JPKI_TRUST_ANCHOR`（PEM 内容または PEM ファイルパス）から起動時に構築し、
/// `AppState` に保持する。未設定の場合、実証明書経路は証明書を一切受理しない
/// （fail-closed）。信頼アンカーは公開情報であり、秘密として扱わない。
#[derive(Clone, Debug)]
pub struct TrustAnchor {
    der: Vec<u8>,
}

/// アンカーが X.509 として解析できないときの固定文言。
const ANCHOR_INVALID: &str = "JPKI_TRUST_ANCHOR is not a valid X.509 certificate";
/// アンカーに証明書が 1 枚だけ含まれることを要求する固定文言。
const ANCHOR_NOT_SINGLE: &str = "JPKI_TRUST_ANCHOR must contain exactly one CERTIFICATE";

impl TrustAnchor {
    /// PEM（単一の CERTIFICATE ブロック）から信頼アンカーを作る。
    pub(crate) fn from_pem(pem: &[u8]) -> Result<Self, String> {
        let (rem, block) = x509_parser::pem::parse_x509_pem(pem)
            .map_err(|_| "JPKI_TRUST_ANCHOR is not a valid PEM certificate".to_string())?;
        if block.label != "CERTIFICATE" {
            return Err("JPKI_TRUST_ANCHOR PEM block must be labeled CERTIFICATE".to_string());
        }
        // 2 枚目以降を黙って無視すると、意図したアンカーと異なる証明書で
        // 検証するおそれがあるため、単一ブロックのみ受け付ける。
        if !rem.iter().all(u8::is_ascii_whitespace) {
            return Err(ANCHOR_NOT_SINGLE.to_string());
        }
        Self::from_der(block.contents)
    }

    /// DER から信頼アンカーを作る。
    pub(crate) fn from_der(der: Vec<u8>) -> Result<Self, String> {
        let (rem, _) = X509Certificate::from_der(&der).map_err(|_| ANCHOR_INVALID.to_string())?;
        if !rem.is_empty() {
            return Err(ANCHOR_NOT_SINGLE.to_string());
        }
        Ok(Self { der })
    }

    fn der(&self) -> &[u8] {
        &self.der
    }
}

/// リーフ証明書が信頼アンカー直下の証明書として検証できるかを確認する。
///
/// 現行依存（x509-parser）にはチェーンパス検証が無いため、単一アンカーとの
/// 直接関係に限定して検証する: 双方の有効期限、アンカーの BasicConstraints CA、
/// リーフが CA でないこと、issuer/subject の一致、アンカー公開鍵による署名。
/// 中間 CA を含む完全なチェーンは扱わない。
fn verify_leaf_against_anchor(
    cert: &X509Certificate<'_>,
    anchor: &TrustAnchor,
) -> Result<(), AppError> {
    let (rem, anchor_cert) = X509Certificate::from_der(anchor.der()).map_err(|_| {
        AppError::Internal("Configured JPKI trust anchor is not a valid X.509 certificate".into())
    })?;
    if !rem.is_empty() {
        return Err(AppError::Internal(
            "Configured JPKI trust anchor has trailing bytes".into(),
        ));
    }
    if !anchor_cert.validity().is_valid() {
        return Err(AppError::Unauthorized(
            "JPKI trust anchor is expired or not yet valid".into(),
        ));
    }
    if !anchor_cert.is_ca() {
        return Err(AppError::Internal(
            "Configured JPKI trust anchor is not a CA certificate".into(),
        ));
    }
    if cert.is_ca() {
        return Err(AppError::Unauthorized(
            "JPKI leaf certificate must not be a CA certificate".into(),
        ));
    }
    if cert.issuer() != anchor_cert.subject() {
        return Err(AppError::Unauthorized(
            "JPKI certificate issuer does not match the trust anchor".into(),
        ));
    }
    cert.verify_signature(Some(anchor_cert.public_key()))
        .map_err(|_| {
            AppError::Unauthorized(
                "JPKI certificate signature does not verify against the trust anchor".into(),
            )
        })?;
    Ok(())
}

/// OID4VP / JPKI プレゼンテーション検証（SEC-02）
pub fn verify_presentation(
    presentation_token: &str,
    explicit_public_key_der: Option<Vec<u8>>,
    allow_mock: bool,
    trust_anchor: Option<&TrustAnchor>,
) -> Result<Vec<u8>, AppError> {
    if presentation_token.len() > MAX_PRESENTATION_TOKEN_LEN {
        return Err(AppError::Unauthorized(
            "JPKI presentation token is too large".into(),
        ));
    }

    if allow_mock && presentation_token == "mock_token" {
        return explicit_public_key_der
            .ok_or_else(|| AppError::Unauthorized("mock_token requires public_key_der".into()));
    }

    let cert_der = decode_certificate_der(presentation_token)?;
    extract_subject_public_key(&cert_der, trust_anchor)
}

fn decode_certificate_der(token: &str) -> Result<Vec<u8>, AppError> {
    if let Ok(vp) = serde_json::from_str::<PresentationEnvelope>(token) {
        // certificate / verifiableCredential の両方を長さ検査する。
        // 実際に使うのは certificate 優先だが、どちらかが上限超過なら早期拒否する。
        for envelope in [&vp.certificate, &vp.verifiable_credential] {
            if let Some(value) = envelope
                && value.len() > MAX_CERT_ENVELOPE_LEN
            {
                return Err(AppError::Unauthorized(
                    "JPKI certificate envelope value is too large".into(),
                ));
            }
        }

        if let Some(cert_b64) = vp.certificate.or(vp.verifiable_credential) {
            let der = base64::engine::general_purpose::STANDARD
                .decode(cert_b64.trim())
                .map_err(|e| AppError::Unauthorized(format!("Invalid certificate base64: {e}")))?;
            return ensure_cert_der_len(der);
        }
    }

    let der = base64::engine::general_purpose::STANDARD
        .decode(token.trim())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token.trim()))
        .map_err(|e| AppError::Unauthorized(format!("Invalid JPKI presentation token: {e}")))?;
    ensure_cert_der_len(der)
}

/// デコード済み DER が上限を超えていないことを X.509 パース前に確認する。
fn ensure_cert_der_len(der: Vec<u8>) -> Result<Vec<u8>, AppError> {
    if der.len() > MAX_CERT_DER_LEN {
        return Err(AppError::Unauthorized(
            "JPKI certificate DER is too large".into(),
        ));
    }
    Ok(der)
}

fn extract_subject_public_key(
    cert_der: &[u8],
    trust_anchor: Option<&TrustAnchor>,
) -> Result<Vec<u8>, AppError> {
    let (rem, cert) = X509Certificate::from_der(cert_der)
        .map_err(|e| AppError::Unauthorized(format!("X.509 parse failed: {e}")))?;

    if !rem.is_empty() {
        return Err(AppError::Unauthorized(
            "X.509 certificate has trailing bytes".into(),
        ));
    }

    if !cert.validity().is_valid() {
        return Err(AppError::Unauthorized(
            "Certificate is expired or not yet valid".into(),
        ));
    }

    // 発行者=主体の DN 一致は自己署名の予備検知にとどめ、暗号学的自己署名検証を主判定とする。
    // verify_signature(None) は証明書自身の公開鍵で署名を検証するため、
    // issuer 名を別名に変えた自己署名（署名鍵と主体鍵が同一）も拒否できる。
    if cert.issuer() == cert.subject() || cert.verify_signature(None).is_ok() {
        return Err(AppError::Unauthorized(
            "Self-signed JPKI certificate is not trusted".into(),
        ));
    }

    // 信頼アンカー未設定では検証できないため受理しない（fail-closed）。
    // 設定済みでもアンカーへ到達できない証明書は拒否する。
    let Some(anchor) = trust_anchor else {
        return Err(AppError::NotImplemented(
            "JPKI trust anchor is not configured; certificate presentation is not available".into(),
        ));
    };
    verify_leaf_against_anchor(&cert, anchor)?;

    let parsed = cert
        .public_key()
        .parsed()
        .map_err(|_| AppError::Unauthorized("JPKI leaf public key cannot be parsed".into()))?;
    if !public_key_meets_policy(&parsed) {
        return Err(AppError::Unauthorized(
            "JPKI leaf public key must be RSA 2048 bits or stronger".into(),
        ));
    }

    Ok(cert.public_key().raw.to_vec())
}

#[derive(Debug, Deserialize)]
struct PresentationEnvelope {
    certificate: Option<String>,
    #[serde(rename = "verifiableCredential")]
    verifiable_credential: Option<String>,
}

/// 所有証明（nonce 署名検証）用の envelope。
///
/// 外部仕様（OID4VP の証明形式・nonce 発行契約）が確定する前の先行定義であり、
/// 既存の `PresentationEnvelope` は一切変更しない（後方互換）。
/// 結線は開発用モック経路の `auth_verify` のみ。実証明書経路
/// (`verify_presentation`) は従来どおりこの型をデコードしない。
///
/// `deny_unknown_fields` により、仕様外のキーを含む JSON は受け付けない。
#[allow(dead_code)] // 参照はモック経路のみ（実証明書経路は adapter 境界で未結線）。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofOfPossession {
    /// 検証対象の nonce。発行契約が確定するまでは文字列として保持する。
    pub nonce: String,
    /// nonce に対する署名値（base64 等で符号化されたバイト列を想定）。
    pub signature: String,
}

/// nonce に対する所有証明署名を検証する純粋関数。
///
/// 公開鍵 DER（SPKI）・nonce・署名だけを入力とし、RSASSA-PKCS1-v1_5 + SHA-256
/// による検証の成否のみを返す。セッション／トークン等の認証状態は一切変更しない。
///
/// 結線状況: `auth_verify` の開発用モック分岐からのみ呼ぶ（opt-in の PoP）。
/// 実証明書経路の `verify_presentation` は従来どおり呼ばない。
/// 信頼アンカーが未配布のため、実証明書の所有証明は adapter 境界の未決事項。
///
/// # Errors
/// 公開鍵 DER のデコード失敗、または署名が無効な場合は `AppError::Unauthorized`。
#[allow(dead_code)] // 呼び出しはモック経路のみ（実証明書経路は未結線）。
pub fn verify_proof_of_possession(
    public_key_der: &[u8],
    nonce: &str,
    signature: &[u8],
) -> Result<(), AppError> {
    let public_key = rsa::PublicKey::from_public_key_der(public_key_der)
        .map_err(|e| AppError::Unauthorized(format!("Invalid PoP public key DER: {e}")))?;
    public_key
        .pkcs1v15_verify::<Sha256>(nonce.as_bytes(), signature)
        .map_err(|_| AppError::Unauthorized("Proof-of-possession signature is invalid".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// テスト専用の決定的 RNG（`rsa::rand_core::TryRng` を実装）。
    struct KeyGenRng(u64);

    impl KeyGenRng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    impl rsa::rand_core::TryRng for KeyGenRng {
        type Error = rsa::rand_core::Infallible;

        fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
            Ok((self.next() >> 32) as u32)
        }

        fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
            Ok(self.next())
        }

        fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
            for chunk in dst.chunks_mut(8) {
                let bytes = self.next().to_le_bytes();
                chunk.copy_from_slice(&bytes[..chunk.len()]);
            }
            Ok(())
        }
    }

    impl rsa::rand_core::TryCryptoRng for KeyGenRng {}

    /// `CertificateParams::new` は全証明書が同じ既定 DN になるため、
    /// 発行者と主体を区別できるよう CommonName を明示する。
    fn named_params(cn: &str) -> rcgen::CertificateParams {
        let mut params =
            rcgen::CertificateParams::new(vec![format!("{cn}.jpki.test")]).expect("params");
        let mut dn = rcgen::DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, cn);
        params.distinguished_name = dn;
        params
    }

    /// rcgen は ring バックエンドのため RSA 鍵生成に非対応。
    /// `rsa` crate で生成した PKCS#8 DER を読み込んで RSA 2048 鍵を作る。
    fn rsa_signing_key() -> rcgen::KeyPair {
        use rsa::pkcs8::EncodePrivateKey;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut rng = KeyGenRng(0x9E37_79B9_7F4A_7C15 ^ n.wrapping_mul(0x2545_F491_4F6C_DD1D));
        let key = rsa::PrivateKey::new(&mut rng, 2048).expect("generate RSA 2048 key");
        let der = key.to_pkcs8_der().expect("encode PKCS#8 DER");
        rcgen::KeyPair::try_from(der.as_bytes()).expect("import RSA key into rcgen")
    }

    #[test]
    fn mock_token_requires_allow_flag() {
        assert!(verify_presentation("mock_token", Some(vec![1]), false, None).is_err());
    }

    #[test]
    fn mock_token_with_key_succeeds() {
        let key = vec![1u8, 2, 3];
        let got = verify_presentation("mock_token", Some(key.clone()), true, None).unwrap();
        assert_eq!(got, key);
    }

    /// rcgen の `self_signed` は発行者=主体の自己署名リーフ。
    /// 信頼アンカーが未確定のため受け付けない（鍵は ECDSA P-256 だが、
    /// 自己署名チェックが公開鍵ポリシーより先に働く）。
    #[test]
    fn rejects_self_signed_rcgen_certificate() {
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec!["guild.test".to_string()]).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(cert.der());
        let err = verify_presentation(&b64, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "Self-signed");
    }

    /// 自己署名であれば RSA 2048 bit でも拒否する（自己署名ガードの検証）。
    #[test]
    fn rejects_self_signed_rsa_2048_certificate() {
        let key = rsa_signing_key();
        let params = named_params("self-signed-rsa");
        let cert = params.self_signed(&key).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(cert.der());
        let err = verify_presentation(&b64, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "Self-signed");
    }

    /// CA 署名の RSA 2048 bit リーフは受け付ける（過剰拒否の回帰防止）。
    #[test]
    fn accepts_ca_signed_rsa_2048_certificate() {
        use rcgen::{CertifiedIssuer, IsCa};

        let ca_key = rsa_signing_key();
        let mut ca_params = named_params("jpki-test-ca");
        ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();

        let leaf_key = rsa_signing_key();
        let leaf_params = named_params("jpki-test-leaf");
        let leaf = leaf_params.signed_by(&leaf_key, &ca).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());
        let anchor = TrustAnchor::from_der(ca.der().to_vec()).unwrap();
        let pk = verify_presentation(&b64, None, false, Some(&anchor)).unwrap();
        assert!(!pk.is_empty());
    }

    /// 信頼アンカー未設定では、CA 署名済みのリーフでも受理しない（fail-closed）。
    #[test]
    fn rejects_ca_signed_certificate_without_trust_anchor() {
        use rcgen::{CertifiedIssuer, IsCa};

        let ca_key = rsa_signing_key();
        let mut ca_params = named_params("jpki-test-unanchored-ca");
        ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();

        let leaf_key = rsa_signing_key();
        let leaf = named_params("jpki-test-unanchored-leaf")
            .signed_by(&leaf_key, &ca)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());
        let err = verify_presentation(&b64, None, false, None).unwrap_err();
        assert!(
            matches!(err, AppError::NotImplemented(_)),
            "expected NotImplemented for a missing trust anchor, got {err:?}"
        );
    }

    /// アンカーに設定されていない CA が発行したリーフは issuer 不一致で拒否する。
    #[test]
    fn rejects_certificate_issued_by_unconfigured_ca() {
        use rcgen::{CertifiedIssuer, IsCa};

        let signing_ca_key = rsa_signing_key();
        let mut signing_ca_params = named_params("jpki-test-signing-ca");
        signing_ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let signing_ca = CertifiedIssuer::self_signed(signing_ca_params, signing_ca_key).unwrap();

        let other_ca_key = rsa_signing_key();
        let mut other_ca_params = named_params("jpki-test-other-ca");
        other_ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let other_ca = CertifiedIssuer::self_signed(other_ca_params, other_ca_key).unwrap();

        let leaf_key = rsa_signing_key();
        let leaf = named_params("jpki-test-foreign-leaf")
            .signed_by(&leaf_key, &signing_ca)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());
        let anchor = TrustAnchor::from_der(other_ca.der().to_vec()).unwrap();
        let err = verify_presentation(&b64, None, false, Some(&anchor)).unwrap_err();
        assert_unauthorized_contains(err, "issuer does not match the trust anchor");
    }

    /// issuer DN がアンカーと一致しても、署名鍵が異なれば署名検証で拒否する。
    #[test]
    fn rejects_certificate_with_anchor_subject_but_wrong_signature() {
        use rcgen::{CertifiedIssuer, IsCa};

        // 同一 DN・異なる鍵の CA を 2 つ作り、リーフは 2 つ目が署名する。
        let anchored_ca_key = rsa_signing_key();
        let mut anchored_ca_params = named_params("jpki-test-same-dn-ca");
        anchored_ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let anchored_ca =
            CertifiedIssuer::self_signed(anchored_ca_params, anchored_ca_key).unwrap();

        let signing_ca_key = rsa_signing_key();
        let mut signing_ca_params = named_params("jpki-test-same-dn-ca");
        signing_ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let signing_ca = CertifiedIssuer::self_signed(signing_ca_params, signing_ca_key).unwrap();

        let leaf_key = rsa_signing_key();
        let leaf = named_params("jpki-test-same-dn-leaf")
            .signed_by(&leaf_key, &signing_ca)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());
        let anchor = TrustAnchor::from_der(anchored_ca.der().to_vec()).unwrap();
        let err = verify_presentation(&b64, None, false, Some(&anchor)).unwrap_err();
        assert_unauthorized_contains(err, "signature does not verify against the trust anchor");
    }

    /// DN 比較の迂回攻撃: CA と同一の署名鍵で発行したリーフは issuer != subject だが、
    /// 暗号学的には自身の公開鍵で署名が検証できるため自己署名として拒否する。
    #[test]
    fn rejects_leaf_signed_by_issuer_key_with_different_dn() {
        use rcgen::{CertifiedIssuer, IsCa};

        let ca_key = rsa_signing_key();
        // 同じ PKCS#8 秘密鍵から二つの rcgen::KeyPair を作り、署名鍵と主体鍵を一致させる。
        let shared_key_der = ca_key.serialize_der();
        let mut ca_params = named_params("jpki-test-shared-key-ca");
        ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();

        let leaf_key = rcgen::KeyPair::try_from(shared_key_der).expect("import shared CA key");
        let leaf = named_params("jpki-test-shared-key-leaf")
            .signed_by(&leaf_key, &ca)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());
        let err = verify_presentation(&b64, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "Self-signed");
    }

    /// CA 署名でも非 RSA リーフは鍵ポリシーで拒否する。
    #[test]
    fn rejects_ca_signed_ecdsa_certificate() {
        use rcgen::{CertifiedIssuer, IsCa};

        let ca_key = rsa_signing_key();
        let mut ca_params = named_params("jpki-test-ec-ca");
        ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();

        let leaf_key = rcgen::KeyPair::generate().unwrap(); // ECDSA P-256
        let leaf_params = named_params("jpki-test-ec-leaf");
        let leaf = leaf_params.signed_by(&leaf_key, &ca).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());
        let anchor = TrustAnchor::from_der(ca.der().to_vec()).unwrap();
        let err = verify_presentation(&b64, None, false, Some(&anchor)).unwrap_err();
        assert_unauthorized_contains(err, "RSA 2048");
    }

    /// 鍵ポリシー自体の境界（2048 受理 / 1024 拒否 / 非 RSA 拒否）。
    #[test]
    fn public_key_policy_requires_rsa_2048() {
        use x509_parser::public_key::RSAPublicKey;
        let exponent = [0x01u8, 0x00, 0x01];
        // DER INTEGER の最上位ビットが 1 の場合、先頭に 0x00 が付く。
        // key_size() はその先頭バイトを除いた長さ * 8 を返す。
        let modulus_2048 = [vec![0u8], vec![0x80; 256]].concat();
        let modulus_4096 = [vec![0u8], vec![0x80; 512]].concat();
        let modulus_1024 = [vec![0u8], vec![0x80; 128]].concat();
        let modulus_16384 = [vec![0u8], vec![0x80; 2048]].concat();
        let strong = PublicKey::RSA(RSAPublicKey {
            modulus: &modulus_2048,
            exponent: &exponent,
        });
        let strong_4096 = PublicKey::RSA(RSAPublicKey {
            modulus: &modulus_4096,
            exponent: &exponent,
        });
        let weak = PublicKey::RSA(RSAPublicKey {
            modulus: &modulus_1024,
            exponent: &exponent,
        });
        let oversized = PublicKey::RSA(RSAPublicKey {
            modulus: &modulus_16384,
            exponent: &exponent,
        });
        assert!(public_key_meets_policy(&strong));
        assert!(public_key_meets_policy(&strong_4096));
        assert!(!public_key_meets_policy(&weak));
        assert!(!public_key_meets_policy(&oversized));
        assert!(!public_key_meets_policy(&PublicKey::Unknown(&[])));
    }

    #[test]
    fn rejects_certificate_der_with_trailing_bytes() {
        use rcgen::{CertifiedIssuer, IsCa};

        let ca_key = rsa_signing_key();
        let mut ca_params = named_params("jpki-test-trailing-ca");
        ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();

        let leaf_key = rsa_signing_key();
        let leaf = named_params("jpki-test-trailing-leaf")
            .signed_by(&leaf_key, &ca)
            .unwrap();
        let mut der_with_trailing = leaf.der().as_ref().to_vec();
        der_with_trailing.push(0x00);
        let b64 = base64::engine::general_purpose::STANDARD.encode(der_with_trailing);
        let err = verify_presentation(&b64, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "trailing bytes");
    }

    fn assert_unauthorized_contains(err: AppError, needle: &str) {
        match err {
            AppError::Unauthorized(msg) => assert!(
                msg.contains(needle),
                "expected Unauthorized message containing {needle:?}, got {msg:?}"
            ),
            other => panic!("expected AppError::Unauthorized, got {other:?}"),
        }
    }

    #[test]
    fn invalid_base64_token_is_unauthorized() {
        let err = verify_presentation("!!!not-base64!!!", None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "Invalid JPKI presentation token");
    }

    #[test]
    fn non_x509_bytes_are_rejected() {
        // "AAECAw==" is valid base64 for 00 01 02 03, not a DER X.509 certificate.
        let err = verify_presentation("AAECAw==", None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "X.509 parse failed");
    }

    #[test]
    fn expired_certificate_is_rejected() {
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["expired.test".to_string()]).unwrap();
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2021, 1, 1);
        let cert = params.self_signed(&key_pair).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(cert.der());
        let err = verify_presentation(&b64, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "Certificate is expired or not yet valid");
    }

    #[test]
    fn envelope_without_credentials_falls_back_to_raw_token() {
        // Both fields are None: decode_certificate_der must fall through to raw
        // base64 decoding of the JSON text, which then fails.
        let json = r#"{"certificate":null,"verifiableCredential":null}"#;
        let err = verify_presentation(json, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "Invalid JPKI presentation token");
    }

    #[test]
    fn empty_token_is_rejected() {
        // "" is valid base64 for an empty byte sequence, so it reaches X.509 parsing.
        let err = verify_presentation("", None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "X.509 parse failed");
    }

    /// 64 KiB 超の提示トークンは base64 デコード前に Unauthorized で拒否する。
    #[test]
    fn oversized_presentation_token_is_unauthorized() {
        let token = "A".repeat(MAX_PRESENTATION_TOKEN_LEN + 1);
        let err = verify_presentation(&token, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "presentation token is too large");
    }

    /// envelope 内の証明書文字列が 64 KiB 超なら base64 デコード前に拒否する。
    #[test]
    fn oversized_envelope_certificate_is_rejected_before_base64_decode() {
        let json = format!(
            r#"{{"certificate":"{}"}}"#,
            "A".repeat(MAX_CERT_ENVELOPE_LEN + 1)
        );
        let err = decode_certificate_der(&json).unwrap_err();
        assert_unauthorized_contains(err, "certificate envelope value is too large");
    }

    /// certificate が正しい base64 でも verifiableCredential が 64 KiB 超なら拒否する。
    /// 旧実装は certificate だけを検査するため、このケースを見落としていた。
    #[test]
    fn oversized_verifiable_credential_is_rejected_even_with_valid_certificate() {
        let json = format!(
            r#"{{"certificate":"AAECAw==","verifiableCredential":"{}"}}"#,
            "A".repeat(MAX_CERT_ENVELOPE_LEN + 1)
        );
        let err = decode_certificate_der(&json).unwrap_err();
        assert_unauthorized_contains(err, "certificate envelope value is too large");
    }

    /// verifiableCredential が正しい base64 でも certificate が 64 KiB 超なら拒否する。
    #[test]
    fn oversized_certificate_is_rejected_even_with_valid_verifiable_credential() {
        let json = format!(
            r#"{{"certificate":"{}","verifiableCredential":"AAECAw=="}}"#,
            "A".repeat(MAX_CERT_ENVELOPE_LEN + 1)
        );
        let err = decode_certificate_der(&json).unwrap_err();
        assert_unauthorized_contains(err, "certificate envelope value is too large");
    }

    /// 両フィールドが有効な base64 の場合、certificate が優先して使われる。
    /// "AAECAw==" -> 00 01 02 03 / "AAAA" -> 00 00 00 で使われた側を識別する。
    #[test]
    fn envelope_with_both_fields_uses_certificate() {
        let json = r#"{"certificate":"AAECAw==","verifiableCredential":"AAAA"}"#;
        let der = decode_certificate_der(json).unwrap();
        assert_eq!(der, vec![0u8, 1, 2, 3]);
    }

    /// verify_presentation 経由でも両フィールド検査のパスを通す（トークン全体は上限内）。
    /// verifiableCredential に単体では拒否される自己署名証明書を入れ、
    /// certificate が優先された場合のみ受理されるようにする。
    #[test]
    fn envelope_with_both_fields_is_accepted_via_verify_presentation() {
        use rcgen::{CertifiedIssuer, IsCa};

        let ca_key = rsa_signing_key();
        let mut ca_params = named_params("jpki-test-ca-envelope");
        ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();

        let leaf_key = rsa_signing_key();
        let leaf_params = named_params("jpki-test-leaf-envelope");
        let leaf = leaf_params.signed_by(&leaf_key, &ca).unwrap();
        let cert_b64 = base64::engine::general_purpose::STANDARD.encode(leaf.der());

        let vc_key = rcgen::KeyPair::generate().unwrap();
        let vc = named_params("jpki-test-vc-envelope")
            .self_signed(&vc_key)
            .unwrap();
        let vc_b64 = base64::engine::general_purpose::STANDARD.encode(vc.der());

        let json = format!(r#"{{"certificate":"{cert_b64}","verifiableCredential":"{vc_b64}"}}"#);
        assert!(json.len() <= MAX_PRESENTATION_TOKEN_LEN);
        let anchor = TrustAnchor::from_der(ca.der().to_vec()).unwrap();
        let pk = verify_presentation(&json, None, false, Some(&anchor)).unwrap();
        assert!(!pk.is_empty());
    }

    /// デコード後の DER が 16 KiB 超なら X.509 パース前に拒否する。
    #[test]
    fn oversized_decoded_certificate_der_is_rejected() {
        let der = vec![0u8; MAX_CERT_DER_LEN + 1];
        let token = base64::engine::general_purpose::STANDARD.encode(der);
        let err = verify_presentation(&token, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "certificate DER is too large");
    }

    /// 境界値ちょうど 16 KiB の DER は長さガードを通り、X.509 パースで拒否される。
    #[test]
    fn certificate_der_at_limit_reaches_x509_parse() {
        let der = vec![0u8; MAX_CERT_DER_LEN];
        let token = base64::engine::general_purpose::STANDARD.encode(der);
        let err = verify_presentation(&token, None, false, None).unwrap_err();
        assert_unauthorized_contains(err, "X.509 parse failed");
    }
}
