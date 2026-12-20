#[cfg(feature = "audit")]
use rsa::sha2::Sha256 as RsaSha256;
#[cfg(feature = "audit")]
use rsa::{
    PrivateKey,
    pkcs8::{DecodePrivateKey, EncodePublicKey},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ForensicError;
#[cfg(feature = "audit")]
use crate::verify_rsa_signature;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AuditLogEntry {
    pub log_id: Option<i64>,
    pub cid: String,
    pub old_status: String,
    pub new_status: String,
    pub changed_by: String,
    pub reason: String,
    pub previous_log_hash: String, // Chain for integrity
}

impl AuditLogEntry {
    /// v1（既存互換）。フィールドを単純連結するため、値の境界が曖昧になる。
    /// 既存DBの検証にのみ使用し、新規エントリの生成には使わない。
    pub fn calculate_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.cid.as_bytes());
        hasher.update(self.old_status.as_bytes());
        hasher.update(self.new_status.as_bytes());
        hasher.update(self.changed_by.as_bytes());
        hasher.update(self.reason.as_bytes());
        hasher.update(self.previous_log_hash.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// v2: フィールドに長さプレフィックスを付け、値の境界を一意にする。
    /// 例: cid="ab", old="c" と cid="a", old="bc" は異なるハッシュになる。
    pub fn calculate_hash_v2(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"OPENILLUSTRATION_AUDIT_V2\0");
        for field in [
            self.cid.as_bytes(),
            self.old_status.as_bytes(),
            self.new_status.as_bytes(),
            self.changed_by.as_bytes(),
            self.reason.as_bytes(),
            self.previous_log_hash.as_bytes(),
        ] {
            hasher.update((field.len() as u64).to_le_bytes());
            hasher.update(field);
        }
        hex::encode(hasher.finalize())
    }
}

/// AUDIT-01: 監査ログの欠落・順序入替・末尾切り詰めを検出するための補助情報。
/// これは改ざん不能性を保証するものではなく、ローカルDBの連鎖整合性チェックの範囲である。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditChainDigest {
    pub count: usize,
    pub first_log_id: Option<i64>,
    pub last_log_id: Option<i64>,
    pub root_hash: String,
}

/// 連鎖エントリ（log_id, entry_hash）の連番と Merkle root を計算する。
/// log_id は 1 から連続していることを要求する（欠落・挿入の検出）。
pub fn compute_audit_chain_digest(entries: &[(i64, String)]) -> Result<AuditChainDigest, String> {
    for (expected_id, (log_id, hash)) in (1_i64..).zip(entries.iter()) {
        if *log_id != expected_id {
            return Err(format!(
                "non-contiguous log_id: expected {expected_id}, got {log_id}"
            ));
        }
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("invalid entry_hash at log_id={log_id}"));
        }
    }

    let root_hash = if entries.is_empty() {
        hex::encode(Sha256::digest(b"AUDIT_CHAIN_EMPTY"))
    } else {
        let mut level: Vec<Vec<u8>> = entries
            .iter()
            .map(|(_, hash)| hex::decode(hash).expect("validated hex"))
            .collect();
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len().div_ceil(2));
            for pair in level.chunks(2) {
                let mut hasher = Sha256::new();
                hasher.update(&pair[0]);
                if let Some(right) = pair.get(1) {
                    hasher.update(right);
                }
                next.push(hasher.finalize().to_vec());
            }
            level = next;
        }
        hex::encode(&level[0])
    };

    Ok(AuditChainDigest {
        count: entries.len(),
        first_log_id: entries.first().map(|(id, _)| *id),
        last_log_id: entries.last().map(|(id, _)| *id),
        root_hash,
    })
}

/// `--expect-root` 不一致時の固定エラー文言。
/// expected / computed の root 値は一切含めない（非エコー契約）。
/// verify_audit_log / verify_audit_export の両 CLI で共有し、片方だけの文言変更を構造的に防ぐ。
pub const AUDIT_ROOT_MISMATCH: &str = "audit root mismatch (expected and computed roots withheld)";

/// 現在サポートする監査エクスポート形式のバージョン。
pub const AUDIT_SNAPSHOT_VERSION: u32 = 3;

/// 監査スナップショットの署名アルゴリズム識別子（PQC 移行に向けた暗号アジリティ用）。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuditSignatureAlgorithm {
    /// 既存の RSA PKCS#1 v1.5 + SHA-256（後方互換デフォルト）。
    #[default]
    #[serde(rename = "RS256")]
    RsaPkcs1v15Sha256,
    /// NIST FIPS 204 / RFC 9964 ML-DSA-65（フェーズ 2 予約識別子、署名・検証は未有効化）。
    #[serde(rename = "ML-DSA-65")]
    MlDsa65,
}

impl AuditSignatureAlgorithm {
    /// ワイヤ形式およびドメイン分離プレフィックスに使う正規アルゴリズム名。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RsaPkcs1v15Sha256 => "RS256",
            Self::MlDsa65 => "ML-DSA-65",
        }
    }
}

/// 署名付き監査スナップショット。第三者は公開鍵だけで検証できる。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SignedAuditSnapshot {
    pub version: u32,
    /// 署名アルゴリズム。旧 v3 JSON にフィールドが無い場合は `RS256` とみなす。
    #[serde(default)]
    pub signature_algorithm: AuditSignatureAlgorithm,
    /// reason/details をマスクしたエクスポートか。
    /// true の場合は entry_hash の再計算をスキップする（元の理由がスナップショットに無いため）。
    /// 署名が entry_hash 列全体を保護し、連鎖・連番・Merkle root も検証される。
    #[serde(default)]
    pub reasons_masked: bool,
    pub entries: Vec<AuditSnapshotEntry>,
    /// BAN / UNBAN / PIN 解除の運用判断（ADR-0004 §10）。
    #[serde(default)]
    pub governance_entries: Vec<GovernanceAuditEntry>,
    pub merkle_root: String,
    /// base64 エンコードした署名（署名対象は `signature_payload()`）。
    pub signature: String,
}

/// 公開用に理由テキストをマスクする。空でなければ別文字列であることを示す。
/// 本文は露出させず、長さと有無だけを残す（公開範囲の既定値）。
pub fn mask_reason(reason: &str, include: bool) -> String {
    if include {
        return reason.to_string();
    }
    if reason.is_empty() {
        String::new()
    } else {
        format!("[redacted:{} bytes]", reason.len())
    }
}

/// `mask_reason(reason, false)` が生成し得る値か。
/// 平文はスナップショットに残らないため、再適用による一致は検証できず、
/// 空文字または `[redacted:<ASCII digits> bytes]` の完全一致で判定する。
/// 接頭辞だけを見ると平文がマスク済みと誤判定されるため、末尾と数字部も検証する。
pub(crate) fn reason_is_masked(reason: &str) -> bool {
    if reason.is_empty() {
        return true;
    }
    let Some(inner) = reason.strip_prefix("[redacted:") else {
        return false;
    };
    let Some(digits) = inner.strip_suffix(" bytes]") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// モデレーション画面向けの通報理由要約。
///
/// - 空文字はそのまま返す。
/// - PII を `[redacted]` に置換する。検出対象は以下。
///   - `@` を含むトークン（メールアドレス等）
///   - `://` を含むトークン（括弧等で囲まれた URL を含む）
///   - `www.` で始まるトークン（スキーム無し URL）
///   - IPv4 らしい `\d{1,3}(\.\d{1,3}){3}` 部分列を含むトークン
///   - Unicode 数字（全角数字等）の 4 連続
/// - 最大 120 Unicode 文字。超過時は先頭 119 文字 + `…`（文字境界を守る）。
///
/// 監査エクスポート向けの [`mask_reason`] とは用途が異なるため変更しない。
pub fn summarize_reason(reason: &str) -> String {
    if reason.is_empty() {
        return String::new();
    }

    const MAX_CHARS: usize = 120;

    let mut redacted = String::with_capacity(reason.len());
    let mut token = String::new();
    for ch in reason.chars() {
        if ch.is_whitespace() {
            push_redacted_token(&mut redacted, &token);
            token.clear();
            redacted.push(ch);
        } else {
            token.push(ch);
        }
    }
    push_redacted_token(&mut redacted, &token);

    // 置換で文字数が伸びる場合があるため、上限は置換後に適用する。
    if redacted.chars().count() <= MAX_CHARS {
        return redacted;
    }
    let mut summarized: String = redacted.chars().take(MAX_CHARS - 1).collect();
    summarized.push('…');
    summarized
}

/// 空白区切りの 1 トークンを PII 置換して `out` に追加する。
fn push_redacted_token(out: &mut String, token: &str) {
    if token.is_empty() {
        return;
    }
    // トークン全体が秘密情報と判定できるケース。
    if token.contains('@')
        || token.contains("://")
        || starts_with_www(token)
        || contains_ipv4_like(token)
    {
        out.push_str("[redacted]");
        return;
    }

    // トークン内の Unicode 数字 4 連続は部分置換する（既存挙動を維持）。
    let mut run = String::new();
    for ch in token.chars() {
        if ch.is_numeric() {
            run.push(ch);
        } else {
            push_numeric_run(out, &run);
            run.clear();
            out.push(ch);
        }
    }
    push_numeric_run(out, &run);
}

/// Unicode 数字の連続が 4 桁以上なら `[redacted]` に置換する。
/// 全角数字は UTF-8 で 3 バイトなので、バイト数ではなく文字数で判定する。
fn push_numeric_run(out: &mut String, run: &str) {
    if run.chars().count() >= 4 {
        out.push_str("[redacted]");
    } else {
        out.push_str(run);
    }
}

/// トークンが `www.` で始まるか（大文字小文字を区別しない）。
fn starts_with_www(token: &str) -> bool {
    token
        .as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"www."))
}

/// トークン内に IPv4 らしい `\d{1,3}(\.\d{1,3}){3}` 部分列があるか。
/// 各セグメントの 0-255 範囲は厳密に検査しない（検出は過剰気味でよい）。
fn contains_ipv4_like(token: &str) -> bool {
    let chars: Vec<char> = token.chars().collect();
    for start in 0..chars.len() {
        if !chars[start].is_numeric() {
            continue;
        }
        let mut pos = start;
        let mut segments = 0;
        loop {
            let mut len = 0;
            while pos < chars.len() && chars[pos].is_numeric() && len < 3 {
                pos += 1;
                len += 1;
            }
            if len == 0 {
                break;
            }
            segments += 1;
            if segments == 4 {
                return true;
            }
            if pos >= chars.len() || chars[pos] != '.' {
                break;
            }
            pos += 1; // 区切りドット
        }
    }
    false
}

/// 運用判断の監査イベント。コンテンツ監査とは別テーブルから抽出する。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct GovernanceAuditEntry {
    pub log_id: i64,
    pub action: String,
    pub target: String,
    pub actor_hash: String,
    pub reason: String,
    pub details: Option<String>,
    pub created_at: String,
}

/// スナップショットに含まれる監査エントリ。第三者がハッシュと連鎖を再計算できる。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct AuditSnapshotEntry {
    pub log_id: i64,
    pub cid: String,
    pub old_status: String,
    pub new_status: String,
    pub changed_by: String,
    pub reason: String,
    pub previous_log_hash: String,
    pub entry_hash: String,
}

impl AuditSnapshotEntry {
    /// v2 ハッシュを再計算し、保存された entry_hash と一致するか確認する。
    pub fn verify_hash(&self) -> bool {
        let entry = AuditLogEntry {
            log_id: Some(self.log_id),
            cid: self.cid.clone(),
            old_status: self.old_status.clone(),
            new_status: self.new_status.clone(),
            changed_by: self.changed_by.clone(),
            reason: self.reason.clone(),
            previous_log_hash: self.previous_log_hash.clone(),
        };
        entry.calculate_hash_v2() == self.entry_hash
    }
}

impl SignedAuditSnapshot {
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// 署名対象の正規化バイト列。JSON のフィールド順に依存しない。
    pub fn signature_payload(&self) -> Vec<u8> {
        let entries_json =
            serde_json::to_string(&self.entries).expect("serializing audit entries cannot fail");
        let governance_json = serde_json::to_string(&self.governance_entries)
            .expect("serializing governance entries cannot fail");
        // 後方互換: 既存 RS256 の v3 スナップショットは旧形式の署名対象を維持する。
        // 非レガシー（ML-DSA-65 等の将来アルゴリズム）は `alg=<name>` をプレフィックスに
        // 含めてドメイン分離し、アルゴリズム差し替え攻撃（downgrade/substitution）を防ぐ。
        if self.signature_algorithm == AuditSignatureAlgorithm::RsaPkcs1v15Sha256 {
            if self.reasons_masked {
                format!(
                    "OPENILLUSTRATION_AUDIT_EXPORT_V3\0{}\0masked\0{}\0{}\0{}",
                    self.version, entries_json, governance_json, self.merkle_root
                )
                .into_bytes()
            } else {
                format!(
                    "OPENILLUSTRATION_AUDIT_EXPORT_V3\0{}\0{}\0{}\0{}",
                    self.version, entries_json, governance_json, self.merkle_root
                )
                .into_bytes()
            }
        } else {
            let alg = self.signature_algorithm.as_str();
            if self.reasons_masked {
                format!(
                    "OPENILLUSTRATION_AUDIT_EXPORT_V3\0alg={}\0{}\0masked\0{}\0{}\0{}",
                    alg, self.version, entries_json, governance_json, self.merkle_root
                )
                .into_bytes()
            } else {
                format!(
                    "OPENILLUSTRATION_AUDIT_EXPORT_V3\0alg={}\0{}\0{}\0{}\0{}",
                    alg, self.version, entries_json, governance_json, self.merkle_root
                )
                .into_bytes()
            }
        }
    }

    /// エントリ列のハッシュ連鎖・連番・Merkle root を再計算して検証する。
    /// 単体呼び出しでも未サポート版を受理しないよう、先頭でバージョンを検証する。
    pub fn verify_chain(&self) -> Result<(), ForensicError> {
        if self.version != AUDIT_SNAPSHOT_VERSION {
            return Err(ForensicError::InvalidSignature(format!(
                "unsupported audit snapshot version: {}",
                self.version
            )));
        }
        // reasons_masked=true のとき、すべての entry の reason がマスク済みであることを検証する。
        // 署名対象 `signature_payload()` は reasons_masked=true のとき entries_json を
        // "masked" 印付きで含めるため、この検査は署名対象に含まれるフィールドの整合性確認であり、
        // 署名検証結果と矛盾しない（署名時に sign_audit_snapshot も同じ判定で拒否する）。
        // entry_hash は元の理由が無いためマスク版では再計算しない（下の分岐を参照）。
        if self.reasons_masked {
            for entry in &self.entries {
                if !reason_is_masked(&entry.reason) {
                    return Err(ForensicError::InvalidSignature(format!(
                        "unmasked entry reason with reasons_masked=true at log_id={}",
                        entry.log_id
                    )));
                }
            }
        }
        let mut expected_prev = "GENESIS_HASH".to_string();
        for (index, entry) in self.entries.iter().enumerate() {
            let expected_id = index as i64 + 1;
            if entry.log_id != expected_id {
                return Err(ForensicError::InvalidSignature(format!(
                    "non-contiguous log_id: expected {expected_id}, got {}",
                    entry.log_id
                )));
            }
            if !self.reasons_masked && !entry.verify_hash() {
                return Err(ForensicError::InvalidSignature(format!(
                    "entry_hash mismatch at log_id={}",
                    entry.log_id
                )));
            }
            if entry.previous_log_hash != expected_prev {
                return Err(ForensicError::InvalidSignature(format!(
                    "chain mismatch at log_id={}",
                    entry.log_id
                )));
            }
            expected_prev = entry.entry_hash.clone();
        }
        let digest = compute_audit_chain_digest(
            &self
                .entries
                .iter()
                .map(|entry| (entry.log_id, entry.entry_hash.clone()))
                .collect::<Vec<_>>(),
        )
        .map_err(ForensicError::InvalidSignature)?;
        if digest.root_hash != self.merkle_root {
            return Err(ForensicError::InvalidSignature(
                "Merkle root mismatch".to_string(),
            ));
        }
        Ok(())
    }
}

/// PEM 秘密鍵でスナップショットに署名する。
#[cfg(feature = "audit")]
pub fn sign_audit_snapshot(
    snapshot: &SignedAuditSnapshot,
    private_key_pem: &str,
) -> Result<String, ForensicError> {
    if snapshot.version != AUDIT_SNAPSHOT_VERSION {
        return Err(ForensicError::InvalidSignature(format!(
            "unsupported audit snapshot version: {}",
            snapshot.version
        )));
    }
    // reasons_masked=true で平文 reason が残っていると、検証側は entry_hash の
    // 再計算をスキップするため検出できない。署名時に拒否する。
    // governance_entries は既存の正常スナップショットに平文が残り得るため対象外。
    if snapshot.reasons_masked {
        for entry in &snapshot.entries {
            if !reason_is_masked(&entry.reason) {
                return Err(ForensicError::InvalidSignature(format!(
                    "unmasked entry reason with reasons_masked=true at log_id={}",
                    entry.log_id
                )));
            }
        }
    }
    match snapshot.signature_algorithm {
        AuditSignatureAlgorithm::RsaPkcs1v15Sha256 => {
            let key = PrivateKey::from_pkcs8_pem(private_key_pem)
                .map_err(|e| ForensicError::Crypto(format!("Invalid private key: {e}")))?;
            let signing_key = rsa::pkcs1v15::SigningKey::<RsaSha256>::new(key);
            use rsa::signature::{SignatureEncoding, Signer};
            let signature = signing_key.sign(&snapshot.signature_payload());
            Ok(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                signature.to_bytes(),
            ))
        }
        AuditSignatureAlgorithm::MlDsa65 => Err(ForensicError::InvalidSignature(format!(
            "unsupported signature algorithm: {} (not yet enabled)",
            snapshot.signature_algorithm.as_str()
        ))),
    }
}

/// 公開鍵 DER でスナップショット署名を検証する。
#[cfg(feature = "audit")]
pub fn verify_audit_snapshot(
    snapshot: &SignedAuditSnapshot,
    public_key_der: &[u8],
) -> Result<(), ForensicError> {
    // 未知の形式は fail-closed で拒否する（署名が正しくても受理しない）。
    if snapshot.version != AUDIT_SNAPSHOT_VERSION {
        return Err(ForensicError::InvalidSignature(format!(
            "unsupported audit snapshot version: {}",
            snapshot.version
        )));
    }
    match snapshot.signature_algorithm {
        AuditSignatureAlgorithm::RsaPkcs1v15Sha256 => {
            let signature = base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                &snapshot.signature,
            )
            .map_err(|e| ForensicError::InvalidSignature(format!("Invalid base64: {e}")))?;
            verify_rsa_signature(public_key_der, &snapshot.signature_payload(), &signature)?;
            snapshot.verify_chain()
        }
        AuditSignatureAlgorithm::MlDsa65 => Err(ForensicError::InvalidSignature(format!(
            "unsupported signature algorithm: {} (not yet enabled)",
            snapshot.signature_algorithm.as_str()
        ))),
    }
}

/// PEM 秘密鍵から公開鍵 DER を導出する（配布用）。
#[cfg(feature = "audit")]
pub fn public_key_der_from_private_pem(private_key_pem: &str) -> Result<Vec<u8>, ForensicError> {
    let key = PrivateKey::from_pkcs8_pem(private_key_pem)
        .map_err(|e| ForensicError::Crypto(format!("Invalid private key: {e}")))?;
    key.to_public_key()
        .to_public_key_der()
        .map(|der| der.as_ref().to_vec())
        .map_err(|e| ForensicError::Crypto(format!("Public key encoding failed: {e}")))
}
