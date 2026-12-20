#[cfg(test)]
mod unique_violation_tests {
    use super::super::handlers::is_unique_constraint_violation;

    const REUSE_COLUMNS: &str = "UNIQUE constraint failed: payment_orders.chain_id, payment_orders.tx_hash, payment_orders.log_index";

    #[test]
    fn local_unique_error_is_detected() {
        let error = libsql::Error::SqliteFailure(2067, REUSE_COLUMNS.to_string());
        assert!(is_unique_constraint_violation(&error));
        // 同じ UNIQUE 違反でも対象インデックスでなければ再利用扱いにしない。
        let other_index = libsql::Error::SqliteFailure(
            2067,
            "UNIQUE constraint failed: payment_orders.derivation_index".to_string(),
        );
        assert!(!is_unique_constraint_violation(&other_index));
        let other = libsql::Error::SqliteFailure(5, "database is locked".to_string());
        assert!(!is_unique_constraint_violation(&other));
    }

    #[test]
    fn remote_unique_error_is_detected_by_code_and_extended_code() {
        let by_extended = libsql::Error::RemoteSqliteFailure(19, 2067, REUSE_COLUMNS.to_string());
        assert!(is_unique_constraint_violation(&by_extended));

        let by_basic = libsql::Error::RemoteSqliteFailure(2067, 0, REUSE_COLUMNS.to_string());
        assert!(is_unique_constraint_violation(&by_basic));

        // メッセージ文字列だけでは UNIQUE 判定しない（文字列フォールバックの廃止）。
        let by_message = libsql::Error::RemoteSqliteFailure(19, 0, REUSE_COLUMNS.to_string());
        assert!(!is_unique_constraint_violation(&by_message));

        let other = libsql::Error::RemoteSqliteFailure(19, 5, "database is locked".to_string());
        assert!(!is_unique_constraint_violation(&other));
    }
}

#[cfg(test)]
mod receiving_address_tests {
    use super::super::{
        RECEIVING_XPUB_CONTAINS_XPRV_ERROR, RECEIVING_XPUB_INVALID_ERROR,
        RECEIVING_XPUB_LEGACY_XPRV_ERROR, address_from_verifying_key, derive_receiving_address,
        receiving_xpub_startup_error,
    };
    use coins_bip32::xkeys::XPriv;

    // 公開テストベクタのみを使う（実在の秘密鍵はテストに持ち込まない）。
    // BIP39 の公開テスト用ニーモニック "abandon abandon ... about"（空パスフレーズ）は
    // 広く公開されたテスト値であり、ここから導くシード・鍵・アドレスもすべて公開情報である。
    const ABANDON_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    // 上記ニーモニック（空パスフレーズ）の公開シード値（BIP39 テストベクタ）。
    const ABANDON_SEED_HEX: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";

    fn hmac_sha512(key: &[u8], message: &[u8]) -> [u8; 64] {
        use sha2::{Digest, Sha512};

        let mut key_block = [0u8; 128];
        if key.len() > 128 {
            let hashed = Sha512::digest(key);
            key_block[..64].copy_from_slice(&hashed);
        } else {
            key_block[..key.len()].copy_from_slice(key);
        }
        let mut inner_pad = [0u8; 128];
        let mut outer_pad = [0u8; 128];
        for (index, block_byte) in key_block.iter().enumerate() {
            inner_pad[index] = block_byte ^ 0x36;
            outer_pad[index] = block_byte ^ 0x5c;
        }
        let mut inner = Sha512::new();
        inner.update(inner_pad);
        inner.update(message);
        let inner_hash = inner.finalize();
        let mut outer = Sha512::new();
        outer.update(outer_pad);
        outer.update(inner_hash);
        outer.finalize().into()
    }

    // BIP39 シード導出（PBKDF2-HMAC-SHA512・2048 回・公開仕様）をテスト専用に再現する。
    // 64 バイト出力は単一ブロックで完結するため、ブロック番号 1 の適用のみで足りる。
    fn abandon_seed() -> [u8; 64] {
        let mut message = b"mnemonic".to_vec();
        message.extend_from_slice(&1u32.to_be_bytes());
        let mut block = hmac_sha512(ABANDON_MNEMONIC.as_bytes(), &message);
        let mut seed = block;
        for _ in 1..2048 {
            block = hmac_sha512(ABANDON_MNEMONIC.as_bytes(), &block);
            for (seed_byte, block_byte) in seed.iter_mut().zip(block.iter()) {
                *seed_byte ^= *block_byte;
            }
        }
        seed
    }

    fn abandon_root() -> XPriv {
        // 公開テストベクタのシードから作るルート鍵であり、実在の秘密鍵ではない。
        XPriv::root_from_seed(&abandon_seed(), None).expect("public test vector seed is valid")
    }

    // 移行前の導出方式（xprv から完全パスを派生）をテスト参照として再現する。
    fn address_from_xpriv(root: &XPriv, path: &str) -> String {
        let child = root.derive_path(path).expect("xpriv derivation succeeds");
        let signing_key: &coins_bip32::prelude::SigningKey = child.as_ref();
        let secret = signing_key.to_bytes();
        let key =
            k256::ecdsa::SigningKey::from_slice(&secret[..]).expect("derived test key is valid");
        address_from_verifying_key(key.verifying_key())
    }

    fn xpub_at(root: &XPriv, path: &str) -> String {
        root.derive_path(path)
            .expect("account xpriv derivation succeeds")
            .verify_key()
            .to_base58()
    }

    /// BIP44 テストベクタで、xprv 由来と xpub 由来（depth 3 / depth 4 の両方）が
    /// 同一の Ethereum アドレスを導出することを検証する。
    #[test]
    fn test_xpub_derivation_matches_xpriv_bip44_abandon_vector() {
        assert_eq!(hex::encode(abandon_seed()), ABANDON_SEED_HEX);
        let root = abandon_root();
        let account_xpub = xpub_at(&root, "m/44'/60'/0'");
        let change_xpub = xpub_at(&root, "m/44'/60'/0'/0");
        for index in [0u32, 1, 2] {
            let expected = address_from_xpriv(&root, &format!("m/44'/60'/0'/0/{index}"));
            assert_eq!(
                derive_receiving_address(&account_xpub, index).unwrap(),
                expected,
                "depth 3 xpub must match xpriv derivation at index {index}"
            );
            assert_eq!(
                derive_receiving_address(&change_xpub, index).unwrap(),
                expected,
                "depth 4 xpub must match xpriv derivation at index {index}"
            );
        }
        // 公開テストベクタの既知アドレス（abandon ニーモニックの m/44'/60'/0'/0/0）。
        assert_eq!(
            derive_receiving_address(&change_xpub, 0).unwrap(),
            "0x9858effd232b4033e47d90003d41ec34ecaeda94"
        );

        // xprv とマスター xpub（depth 0）は受け付けない。
        let xprv = root.to_base58();
        assert!(derive_receiving_address(&xprv, 0).is_err());
        let master_xpub = root.verify_key().to_base58();
        assert!(derive_receiving_address(&master_xpub, 0).is_err());
        assert!(derive_receiving_address("not-an-xpub", 0).is_err());
    }

    /// 起動時 fail-closed: xprv が渡されたら起動拒否理由を返し、正常な xpub は通す。
    #[test]
    fn test_receiving_xpub_startup_error_rejects_xprv() {
        use common::env::EnvValue;

        let root = abandon_root();
        let valid_xpub = EnvValue::Utf8(xpub_at(&root, "m/44'/60'/0'/0"));
        let xprv = EnvValue::Utf8(root.to_base58().to_string());
        let missing = EnvValue::Missing;

        assert!(receiving_xpub_startup_error(&missing, &missing).is_none());
        assert!(receiving_xpub_startup_error(&valid_xpub, &missing).is_none());
        assert!(receiving_xpub_startup_error(&EnvValue::Utf8(String::new()), &missing).is_none());
        assert_eq!(
            receiving_xpub_startup_error(&xprv, &missing),
            Some(RECEIVING_XPUB_CONTAINS_XPRV_ERROR)
        );
        assert_eq!(
            receiving_xpub_startup_error(&missing, &xprv),
            Some(RECEIVING_XPUB_LEGACY_XPRV_ERROR)
        );
        assert_eq!(
            receiving_xpub_startup_error(&missing, &EnvValue::NonUtf8),
            Some(RECEIVING_XPUB_LEGACY_XPRV_ERROR)
        );
        assert_eq!(
            receiving_xpub_startup_error(&EnvValue::Utf8("not-an-xpub".to_string()), &missing),
            Some(RECEIVING_XPUB_INVALID_ERROR)
        );
        assert_eq!(
            receiving_xpub_startup_error(&EnvValue::NonUtf8, &missing),
            Some(RECEIVING_XPUB_INVALID_ERROR)
        );
    }
}
