use rsa::PrivateKey;
use sha2::{Digest, Sha256};

use super::*;

#[test]
fn verify_checksum_matches_sha256_hex() {
    let data = b"forensic payload";
    let mut hasher = Sha256::new();
    hasher.update(data);
    let expected = hex::encode(hasher.finalize());
    assert!(verify_checksum(data, &expected));
    assert!(!verify_checksum(data, "deadbeef"));
}

/// 監査対象 1: 不正 DER 公開鍵は Crypto("Invalid public key") で拒否される。
#[test]
fn verify_rsa_signature_rejects_invalid_public_key_der() {
    let data = b"forensic payload";
    let signature = b"any signature bytes";
    // 空、ASN.1 として不正、バイト列だけ与えたゴミ、の 3 系統。
    let invalid_ders: [&[u8]; 3] = [b"", b"not a DER key", &[0xFF; 256]];
    for der in invalid_ders {
        let error = verify_rsa_signature(der, data, signature)
            .expect_err("invalid DER public key must be rejected");
        assert!(
            matches!(&error, ForensicError::Crypto(message) if message.contains("Invalid public key")),
            "expected Crypto(Invalid public key), got {error:?}"
        );
    }
}

/// 監査対象 1: 別鍵で検証すると InvalidSignature になる（正鍵は通る対照付き）。
#[test]
fn verify_rsa_signature_rejects_wrong_key() {
    let (private_pem, public_der) = test_key_pair();
    let (_, wrong_public_der) = test_key_pair_from_seed(0xDEAD_BEEF_0BAD_F00D);
    assert_ne!(
        public_der, wrong_public_der,
        "test precondition: the two key pairs must differ"
    );
    let data = b"forensic payload for wrong-key check";
    let signature = sign_bytes(&private_pem, data);

    assert!(
        verify_rsa_signature(&public_der, data, &signature).is_ok(),
        "control: signature must verify with the correct public key"
    );
    let error = verify_rsa_signature(&wrong_public_der, data, &signature)
        .expect_err("signature must not verify with a different public key");
    assert!(
        matches!(&error, ForensicError::InvalidSignature(_)),
        "expected InvalidSignature, got {error:?}"
    );
}

/// 監査対象 1: 署名バイトの欠落・反転・ゼロ埋めは InvalidSignature になる。
#[test]
fn verify_rsa_signature_rejects_invalid_signature_bytes() {
    let (private_pem, public_der) = test_key_pair();
    let data = b"forensic payload for signature-byte check";
    let valid = sign_bytes(&private_pem, data);
    assert!(verify_rsa_signature(&public_der, data, &valid).is_ok());

    let mut bit_flipped = valid.clone();
    bit_flipped[0] ^= 0x01;
    let zeroed = vec![0u8; valid.len()];
    let invalid_signatures: [&[u8]; 4] = [b"", &valid[..valid.len() - 1], &bit_flipped, &zeroed];
    for signature in invalid_signatures {
        let error = verify_rsa_signature(&public_der, data, signature)
            .expect_err("tampered signature bytes must be rejected");
        assert!(
            matches!(&error, ForensicError::InvalidSignature(_)),
            "expected InvalidSignature for {signature:?}, got {error:?}"
        );
    }
}

/// 署名長ガード: 256..=512 バイトのみ受理し、範囲外は InvalidSignature で拒否する。
#[test]
fn verify_rsa_signature_enforces_signature_length_bounds() {
    let (private_pem, public_der) = test_key_pair();
    let data = b"signature length boundary";
    let valid = sign_bytes(&private_pem, data);
    assert_eq!(valid.len(), 256, "control: RSA 2048 signature is 256 bytes");

    // 空・255・513 バイトは正しい公開鍵でも署名長ガードで拒否する。
    let too_short = vec![0u8; 255];
    let too_long = vec![0u8; 513];
    for signature in [&[][..], &too_short[..], &too_long[..]] {
        let error = verify_rsa_signature(&public_der, data, signature)
            .expect_err("out-of-range signature length must be rejected");
        assert!(
            matches!(&error, ForensicError::InvalidSignature(message)
                if message.contains("signature length must be")),
            "expected length-guard error for {} bytes, got {error:?}",
            signature.len()
        );
    }

    // 境界値 256 バイトはガードを通過して検証へ進む（正常系は受理）。
    assert!(verify_rsa_signature(&public_der, data, &valid).is_ok());
    let mut tampered = valid.clone();
    tampered[0] ^= 0x01;
    let error = verify_rsa_signature(&public_der, data, &tampered).unwrap_err();
    assert!(
        matches!(&error, ForensicError::InvalidSignature(message)
            if !message.contains("signature length must be")),
        "256-byte signature must reach verification, got {error:?}"
    );
}

/// 公開鍵 DER が 2 KiB を超える場合は署名検証前に拒否する。
#[test]
fn verify_rsa_signature_rejects_oversized_public_key_der() {
    let der = vec![0u8; MAX_PUBLIC_KEY_DER_LEN + 1];
    let error = verify_rsa_signature(&der, b"oversized der", &[0u8; 256])
        .expect_err("oversized public key DER must be rejected");
    assert!(
        matches!(&error, ForensicError::Crypto(message)
            if message.contains("Invalid public key") && message.contains("DER length")),
        "expected oversized-DER rejection, got {error:?}"
    );
}

// ---- RSA-3072 / RSA-4096 の正当な署名長が誤拒否されないことの担保 ----

/// 既存の決定論的 RNG を使って、指定ビット数の鍵ペアを生成する（使い回し可能な共通ヘルパー）。
fn test_key_pair_from_seed_with_bits(seed: u64, bits: usize) -> (String, Vec<u8>) {
    use rsa::pkcs8::EncodePrivateKey;
    let mut rng = TestRng(seed);
    let key = PrivateKey::new(&mut rng, bits).unwrap();
    let private_pem = key
        .to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)
        .unwrap()
        .to_string();
    let public_der = public_key_der_from_private_pem(&private_pem).unwrap();
    (private_pem, public_der)
}

/// テスト専用: RSA 鍵生成なしで構造的に正しい SPKI DER を組み立てる。
///
/// n = 2^bits - 1（奇数）, e = 65537 なので `PublicKey::new` の検証を通り、
/// `to_public_key_der()` で実際の SPKI DER が得られる。署名検証自体は通らないが、
/// 「署名長ガードと DER 上限を通過したか」だけを確認する目的には十分である。
/// RSA-4096 の鍵生成が重い場合の代替手段として 4096 bit に使う。
fn synthetic_spki_der(bits: usize) -> Vec<u8> {
    use rsa::pkcs8::EncodePublicKey;
    let modulus_bytes = vec![0xFF_u8; bits / 8];
    let modulus = rsa::BoxedUint::from_be_slice(&modulus_bytes, bits as u32)
        .expect("synthetic modulus must fit its precision");
    let exponent = rsa::BoxedUint::from(65_537_u64);
    let public_key = rsa::PublicKey::new(modulus, exponent)
        .expect("synthetic RSA public key components must be structurally valid");
    public_key
        .to_public_key_der()
        .expect("SPKI DER encoding of the synthetic RSA public key must succeed")
        .as_ref()
        .to_vec()
}

/// ダミー署名が「署名長ガード」を通過して暗号検証まで到達したことを確認する。
///
/// ダミーなので最終結果は必ず InvalidSignature だが、ガードで拒否された場合は
/// メッセージに "signature length must be" が含まれるため、両者を分離できる。
fn assert_passes_length_guard(der: &[u8], data: &[u8], signature: &[u8]) {
    let error = verify_rsa_signature(der, data, signature)
        .expect_err("dummy signature must reach verification and then fail");
    assert!(
        matches!(&error, ForensicError::InvalidSignature(message)
            if !message.contains("signature length must be")),
        "signature of {} bytes must pass the length guard, got {error:?}",
        signature.len()
    );
}

/// RSA-3072（384 バイト）の正当な署名が受理される。
/// 上限を 384 未満に誤変更すると署名長ガードで拒否され、このテストは失敗する。
#[test]
fn verify_rsa_signature_accepts_3072_bit_signature() {
    let (private_pem, public_der) = test_key_pair_from_seed_with_bits(0x3072_5EED, 3072);
    let data = b"rsa-3072 signature length guard check";
    let signature = sign_bytes(&private_pem, data);

    assert_eq!(signature.len(), 384, "RSA-3072 signature must be 384 bytes");
    assert!(
        public_der.len() <= MAX_PUBLIC_KEY_DER_LEN,
        "RSA-3072 SPKI DER must fit the 2 KiB limit, got {}",
        public_der.len()
    );
    assert!(
        verify_rsa_signature(&public_der, data, &signature).is_ok(),
        "legitimate RSA-3072 signature must be accepted"
    );
}

/// RSA-4096（512 バイト）の署名長が上限 `..=512` で受理される。
/// 上限を 511 / 384 に誤変更するとガードエラーへ変わり、このテストは失敗する。
#[test]
fn verify_rsa_signature_accepts_4096_bit_signature_length() {
    // ガードの契約そのものも明示する（境界値リテラルの mutation 検出）。
    assert_eq!((MIN_RSA_SIGNATURE_LEN, MAX_RSA_SIGNATURE_LEN), (256, 512));

    let der = synthetic_spki_der(4096);
    let signature = vec![0u8; MAX_RSA_SIGNATURE_LEN];
    assert_eq!(signature.len(), 512, "RSA-4096 signature must be 512 bytes");
    // 上限が 511 や 384 に下げられていれば、ここでガードエラーになる。
    assert_passes_length_guard(&der, b"rsa-4096 signature length guard check", &signature);
}

/// RSA-4096 の SPKI 公開鍵 DER は約 550 バイトで、2 KiB 上限に十分収まる。
/// 上限を 512 バイト等に誤変更すると、このテストは失敗する。
#[test]
fn rsa4096_spki_der_fits_under_2kib_limit() {
    let der = synthetic_spki_der(4096);
    assert!(
        (500..=600).contains(&der.len()),
        "4096-bit SPKI DER should be about 550 bytes, got {}",
        der.len()
    );
    assert!(
        der.len() <= MAX_PUBLIC_KEY_DER_LEN,
        "4096-bit SPKI DER must fit the 2 KiB limit, got {}",
        der.len()
    );

    // 振る舞いでも確認する。DER 上限が下がっていれば Crypto エラーになる。
    assert_passes_length_guard(&der, b"rsa-4096 der limit check", &[0u8; 512]);
}

/// 監査対象 5: 不正 PEM は Crypto("Invalid private key") で拒否される。
#[test]
fn public_key_der_from_private_pem_rejects_invalid_pem() {
    let (private_pem, public_der) = test_key_pair();
    assert!(!public_der.is_empty(), "control: valid PEM must yield DER");

    // 正しい PEM の base64 本体を 1 文字だけ壊したものも混入させる。
    let mut corrupted_lines: Vec<String> = private_pem.lines().map(str::to_string).collect();
    let first_char = corrupted_lines[1].chars().next().unwrap();
    let replacement = if first_char == 'A' { 'B' } else { 'A' };
    corrupted_lines[1].replace_range(0..1, &replacement.to_string());
    let corrupted_pem = corrupted_lines.join("\n");

    for pem in ["", "not a PEM", corrupted_pem.as_str()] {
        let error = public_key_der_from_private_pem(pem)
            .expect_err("invalid private key PEM must be rejected");
        assert!(
            matches!(&error, ForensicError::Crypto(message) if message.contains("Invalid private key")),
            "expected Crypto(Invalid private key) for {pem:?}, got {error:?}"
        );
    }
}
