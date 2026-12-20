use rsa::{PrivateKey, pkcs8::DecodePrivateKey};

use super::*;

mod audit_snapshot;
mod cid_and_reason;
mod rsa_signature;

// 決定論的 RNG により RSA 鍵生成を再現可能にする（既存テストと共有）。
pub(super) struct TestRng(u64);
impl rsa::rand_core::TryRng for TestRng {
    type Error = rsa::rand_core::Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Ok((self.next() >> 32) as u32)
    }
    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Ok(self.next())
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        for chunk in dst.chunks_mut(8) {
            let value = self.next().to_le_bytes();
            chunk.copy_from_slice(&value[..chunk.len()]);
        }
        Ok(())
    }
}
impl TestRng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}
impl rsa::rand_core::TryCryptoRng for TestRng {}

/// シードを指定して決定論的に RSA 鍵ペアを生成する（既存テストと共有）。
pub(super) fn test_key_pair_from_seed(seed: u64) -> (String, Vec<u8>) {
    use rsa::pkcs8::EncodePrivateKey;
    let mut rng = TestRng(seed);
    let key = PrivateKey::new(&mut rng, 2048).unwrap();
    let private_pem = key
        .to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)
        .unwrap()
        .to_string();
    let public_der = public_key_der_from_private_pem(&private_pem).unwrap();
    (private_pem, public_der)
}

pub(super) fn test_key_pair() -> (String, Vec<u8>) {
    test_key_pair_from_seed(0x9E37_79B9_7F4A_7C15)
}

/// 生データへ PKCS#1 v1.5 + SHA-256 署名する（署名検証エラーパスの対照用）。
/// rsa::signature::Signer は入力をハッシュするため、verify_rsa_signature と同じ
/// ダイジェストが使われる。
pub(super) fn sign_bytes(private_pem: &str, data: &[u8]) -> Vec<u8> {
    use rsa::signature::{SignatureEncoding, Signer};
    let key = PrivateKey::from_pkcs8_pem(private_pem).unwrap();
    let signing_key = rsa::pkcs1v15::SigningKey::<RsaSha256>::new(key);
    signing_key.sign(data).to_bytes().to_vec()
}

/// 署名検証だけを独立に行い、連鎖検証と分離して検証できるようにする。
pub(super) fn assert_signature_is_valid(snapshot: &SignedAuditSnapshot, public_der: &[u8]) {
    let signature = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        &snapshot.signature,
    )
    .expect("signature must be valid base64");
    verify_rsa_signature(public_der, &snapshot.signature_payload(), &signature)
        .expect("re-signed signature must verify");
}

/// log_id が 1..=count で連続し、previous_log_hash / entry_hash も整合する列を作る。
pub(super) fn build_chained_entries(count: usize) -> Vec<AuditSnapshotEntry> {
    let mut entries = Vec::with_capacity(count);
    let mut previous = "GENESIS_HASH".to_string();
    for id in 1..=count as i64 {
        let log = AuditLogEntry {
            log_id: Some(id),
            cid: format!("QmTest{id}"),
            old_status: "Approved".into(),
            new_status: "Reported".into(),
            changed_by: "reporter".into(),
            reason: format!("reason-{id}"),
            previous_log_hash: previous.clone(),
        };
        let entry_hash = log.calculate_hash_v2();
        entries.push(AuditSnapshotEntry {
            log_id: id,
            cid: log.cid,
            old_status: log.old_status,
            new_status: log.new_status,
            changed_by: log.changed_by,
            reason: log.reason,
            previous_log_hash: log.previous_log_hash,
            entry_hash: entry_hash.clone(),
        });
        previous = entry_hash;
    }
    entries
}

/// フィールド改ざん後に entry_hash を再計算する（reasons_masked=false 用）。
pub(super) fn refresh_entry_hash(entry: &mut AuditSnapshotEntry) {
    let log = AuditLogEntry {
        log_id: Some(entry.log_id),
        cid: entry.cid.clone(),
        old_status: entry.old_status.clone(),
        new_status: entry.new_status.clone(),
        changed_by: entry.changed_by.clone(),
        reason: entry.reason.clone(),
        previous_log_hash: entry.previous_log_hash.clone(),
    };
    entry.entry_hash = log.calculate_hash_v2();
}

/// entry_hash 列だけから Merkle root を求める（連番チェックに依存しない）。
pub(super) fn merkle_root_of(hashes: &[String]) -> String {
    let pairs: Vec<(i64, String)> = hashes
        .iter()
        .enumerate()
        .map(|(index, hash)| (index as i64 + 1, hash.clone()))
        .collect();
    compute_audit_chain_digest(&pairs).unwrap().root_hash
}

/// 未マスク版スナップショットに（再）署名して返す。
pub(super) fn resign(
    entries: Vec<AuditSnapshotEntry>,
    merkle_root: String,
    private_pem: &str,
) -> SignedAuditSnapshot {
    let mut snapshot = SignedAuditSnapshot {
        version: AUDIT_SNAPSHOT_VERSION,
        signature_algorithm: AuditSignatureAlgorithm::default(),
        reasons_masked: false,
        entries,
        governance_entries: Vec::new(),
        merkle_root,
        signature: String::new(),
    };
    snapshot.signature = sign_audit_snapshot(&snapshot, private_pem).unwrap();
    snapshot
}

pub(super) fn assert_chain_error(snapshot: &SignedAuditSnapshot, fragment: &str) {
    let error = snapshot.verify_chain().expect_err("chain must be rejected");
    match error {
        ForensicError::InvalidSignature(message) => assert!(
            message.contains(fragment),
            "expected error containing {fragment:?}, got {message:?}"
        ),
        other => panic!("expected InvalidSignature, got {other:?}"),
    }
}

pub(super) fn sample_hashes() -> Vec<(i64, String)> {
    (1..=4)
        .map(|id| (id, "a".repeat(63) + &format!("{id:x}")))
        .collect()
}
