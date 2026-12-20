use super::*;

#[test]
fn audit_log_hash_is_deterministic() {
    let entry = AuditLogEntry {
        log_id: None,
        cid: "QmTest".into(),
        old_status: "Approved".into(),
        new_status: "Reported".into(),
        changed_by: "user1".into(),
        reason: "report".into(),
        previous_log_hash: "GENESIS_HASH".into(),
    };
    assert_eq!(entry.calculate_hash(), entry.calculate_hash());

    // 各フィールドを1つずつ変えると両バージョンのハッシュが変わることを検証する。
    // これにより、あるフィールドが計算から漏れても検出できる。
    let base_v1 = entry.calculate_hash();
    let base_v2 = entry.calculate_hash_v2();
    let mutations = [
        (
            "cid",
            AuditLogEntry {
                cid: "QmOther".into(),
                ..entry.clone()
            },
        ),
        (
            "old_status",
            AuditLogEntry {
                old_status: "Reported".into(),
                ..entry.clone()
            },
        ),
        (
            "new_status",
            AuditLogEntry {
                new_status: "Approved".into(),
                ..entry.clone()
            },
        ),
        (
            "changed_by",
            AuditLogEntry {
                changed_by: "user2".into(),
                ..entry.clone()
            },
        ),
        (
            "reason",
            AuditLogEntry {
                reason: "other".into(),
                ..entry.clone()
            },
        ),
        (
            "previous_log_hash",
            AuditLogEntry {
                previous_log_hash: "OTHER_GENESIS".into(),
                ..entry.clone()
            },
        ),
        // log_id は entry_hash に意図的に含めない。連続性チェックと
        // Merkle root の (log_id, entry_hash) タプルで別途カバーする。
    ];
    for (name, mutated) in mutations {
        assert_ne!(
            base_v1,
            mutated.calculate_hash(),
            "v1 must depend on {name}"
        );
        assert_ne!(
            base_v2,
            mutated.calculate_hash_v2(),
            "v2 must depend on {name}"
        );
    }
}

#[test]
fn signed_audit_snapshot_verifies_with_public_key() {
    let (private_pem, public_der) = test_key_pair();

    let entry = AuditLogEntry {
        log_id: Some(1),
        cid: "QmTest".into(),
        old_status: "Approved".into(),
        new_status: "Reported".into(),
        changed_by: "reporter".into(),
        reason: "illegal".into(),
        previous_log_hash: "GENESIS_HASH".into(),
    };
    let entry_hash = entry.calculate_hash_v2();
    let snapshot_entry = AuditSnapshotEntry {
        log_id: 1,
        cid: entry.cid.clone(),
        old_status: entry.old_status.clone(),
        new_status: entry.new_status.clone(),
        changed_by: entry.changed_by.clone(),
        reason: entry.reason.clone(),
        previous_log_hash: entry.previous_log_hash.clone(),
        entry_hash: entry_hash.clone(),
    };
    let digest = compute_audit_chain_digest(&[(1, entry_hash.clone())]).unwrap();
    let governance = GovernanceAuditEntry {
        log_id: 1,
        action: "BAN".into(),
        target: "bad_user".into(),
        actor_hash: "operator".into(),
        reason: "repeated violations".into(),
        details: Some("{\"duration_days\":30}".into()),
        created_at: "2026-11-17T00:00:00Z".into(),
    };
    let mut snapshot = SignedAuditSnapshot {
        version: 3,
        signature_algorithm: AuditSignatureAlgorithm::default(),
        reasons_masked: false,
        entries: vec![snapshot_entry.clone()],
        governance_entries: vec![governance.clone()],
        merkle_root: digest.root_hash.clone(),
        signature: String::new(),
    };
    snapshot.signature = sign_audit_snapshot(&snapshot, &private_pem).unwrap();
    assert!(verify_audit_snapshot(&snapshot, &public_der).is_ok());

    // 後方互換: 既存 v3（フラグ無し）の署名対象は旧形式のまま。
    let legacy_payload = format!(
        "OPENILLUSTRATION_AUDIT_EXPORT_V3\0{}\0{}\0{}\0{}",
        snapshot.version,
        serde_json::to_string(&snapshot.entries).unwrap(),
        serde_json::to_string(&snapshot.governance_entries).unwrap(),
        snapshot.merkle_root
    );
    assert_eq!(snapshot.signature_payload(), legacy_payload.as_bytes());

    let tampered = SignedAuditSnapshot {
        reasons_masked: false,
        entries: vec![AuditSnapshotEntry {
            reason: "tampered".into(),
            ..snapshot_entry.clone()
        }],
        ..snapshot.clone()
    };
    assert!(
        verify_audit_snapshot(&tampered, &public_der).is_err(),
        "tampering with entry content must be detected"
    );

    let tampered_governance = SignedAuditSnapshot {
        reasons_masked: false,
        governance_entries: vec![GovernanceAuditEntry {
            reason: "tampered".into(),
            ..governance.clone()
        }],
        ..snapshot
    };
    assert!(
        verify_audit_snapshot(&tampered_governance, &public_der).is_err(),
        "tampering with governance audit must be detected"
    );

    let unsupported_version = SignedAuditSnapshot {
        version: 999,
        ..tampered_governance
    };
    assert!(
        verify_audit_snapshot(&unsupported_version, &public_der).is_err(),
        "unsupported snapshot versions must be rejected (fail-closed)"
    );

    // マスク済みスナップショットは元の reason が無いため entry_hash 再計算を
    // スキップし、署名・連鎖・Merkle root の検証は行う。
    let mut masked = SignedAuditSnapshot {
        version: 3,
        signature_algorithm: AuditSignatureAlgorithm::default(),
        reasons_masked: true,
        entries: vec![AuditSnapshotEntry {
            reason: "[redacted:6 bytes]".into(),
            ..snapshot_entry
        }],
        governance_entries: vec![governance.clone()],
        merkle_root: digest.root_hash.clone(),
        signature: String::new(),
    };
    masked.signature = sign_audit_snapshot(&masked, &private_pem).unwrap();
    assert!(verify_audit_snapshot(&masked, &public_der).is_ok());
    // フラグ改ざんは署名検証で検出される。
    masked.reasons_masked = false;
    assert!(verify_audit_snapshot(&masked, &public_der).is_err());
}

// ---- 監査で「中リスク・未テスト」と指摘された暗号検証のエラーパス ----

/// 監査対象 2: 不正 base64 署名は署名検証より前に InvalidSignature で拒否される。
#[test]
fn verify_audit_snapshot_rejects_invalid_base64_signature() {
    let (private_pem, public_der) = test_key_pair();
    let entries = build_chained_entries(1);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let valid = resign(entries, merkle_root_of(&hashes), &private_pem);
    assert!(valid.verify_chain().is_ok(), "control: chain must be valid");
    assert!(verify_audit_snapshot(&valid, &public_der).is_ok());

    for broken in ["!!!not-base64!!!", "@@@@", "A"] {
        let mut snapshot = valid.clone();
        snapshot.signature = broken.into();
        let error = verify_audit_snapshot(&snapshot, &public_der)
            .expect_err("invalid base64 signature must be rejected");
        assert!(
            matches!(&error, ForensicError::InvalidSignature(message) if message.contains("Invalid base64")),
            "expected Invalid base64 error for {broken:?}, got {error:?}"
        );
    }
}

/// 監査対象 2: 正しい署名でも別鍵の公開鍵では検証に失敗する。
#[test]
fn verify_audit_snapshot_rejects_wrong_key() {
    let (private_pem, public_der) = test_key_pair();
    let (_, wrong_public_der) = test_key_pair_from_seed(0xDEAD_BEEF_0BAD_F00D);
    assert_ne!(public_der, wrong_public_der);

    let entries = build_chained_entries(2);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let snapshot = resign(entries, merkle_root_of(&hashes), &private_pem);

    assert!(
        snapshot.verify_chain().is_ok(),
        "control: chain must be valid"
    );
    assert!(verify_audit_snapshot(&snapshot, &public_der).is_ok());
    let error = verify_audit_snapshot(&snapshot, &wrong_public_der)
        .expect_err("signature must not verify with a different public key");
    assert!(
        matches!(&error, ForensicError::InvalidSignature(_)),
        "expected InvalidSignature, got {error:?}"
    );
}

/// 監査対象 3: 未サポートバージョンは署名生成時に拒否される（fail-closed）。
#[test]
fn sign_audit_snapshot_rejects_unsupported_version() {
    let (private_pem, _) = test_key_pair();
    let entries = build_chained_entries(1);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let valid = resign(entries, merkle_root_of(&hashes), &private_pem);
    assert!(!valid.signature.is_empty(), "control: signing must succeed");

    for version in [0, 2, AUDIT_SNAPSHOT_VERSION + 1, 999] {
        let mut snapshot = valid.clone();
        snapshot.version = version;
        let error = sign_audit_snapshot(&snapshot, &private_pem)
            .expect_err("unsupported version must be rejected");
        assert!(
            matches!(&error, ForensicError::InvalidSignature(message)
                if message.contains("unsupported audit snapshot version")
                    && message.contains(&version.to_string())),
            "expected version rejection for {version}, got {error:?}"
        );
    }
}

/// 後方互換: `signature_algorithm` フィールドを持たない旧 v3 JSON は
/// `RS256` としてデシリアライズされ、既存署名検証が成功する。
#[test]
fn legacy_snapshot_json_without_signature_algorithm_defaults_to_rs256_and_verifies() {
    let (private_pem, public_der) = test_key_pair();
    let entries = build_chained_entries(2);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let signed = resign(entries, merkle_root_of(&hashes), &private_pem);

    let mut value = serde_json::to_value(&signed).unwrap();
    assert_eq!(value["signature_algorithm"], "RS256");
    value.as_object_mut().unwrap().remove("signature_algorithm");
    let legacy_json = serde_json::to_string(&value).unwrap();

    let parsed: SignedAuditSnapshot = serde_json::from_str(&legacy_json).unwrap();
    assert_eq!(
        parsed.signature_algorithm,
        AuditSignatureAlgorithm::RsaPkcs1v15Sha256
    );
    assert!(verify_audit_snapshot(&parsed, &public_der).is_ok());
}

/// フェーズ 2 予約アルゴリズム `ML-DSA-65` は署名・検証ともに fail-closed で拒否される。
#[test]
fn snapshot_signature_algorithm_ml_dsa_65_fails_closed_on_sign_and_verify() {
    let (private_pem, public_der) = test_key_pair();
    let entries = build_chained_entries(1);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let mut snapshot = resign(entries, merkle_root_of(&hashes), &private_pem);
    snapshot.signature_algorithm = AuditSignatureAlgorithm::MlDsa65;

    let sign_err = sign_audit_snapshot(&snapshot, &private_pem)
        .expect_err("ML-DSA-65 signing must fail closed until enabled");
    assert!(
        matches!(&sign_err, ForensicError::InvalidSignature(message)
            if message.contains("unsupported signature algorithm")
                && message.contains("ML-DSA-65")),
        "expected ML-DSA-65 sign rejection, got {sign_err:?}"
    );

    let verify_err = verify_audit_snapshot(&snapshot, &public_der)
        .expect_err("ML-DSA-65 verification must fail closed until enabled");
    assert!(
        matches!(&verify_err, ForensicError::InvalidSignature(message)
            if message.contains("unsupported signature algorithm")
                && message.contains("ML-DSA-65")),
        "expected ML-DSA-65 verify rejection, got {verify_err:?}"
    );
}

/// 未定義の `signature_algorithm` 文字列は JSON デシリアライズ時に拒否される（fail-closed）。
#[test]
fn snapshot_json_rejects_unknown_signature_algorithm() {
    let (private_pem, _) = test_key_pair();
    let entries = build_chained_entries(1);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let signed = resign(entries, merkle_root_of(&hashes), &private_pem);

    for unknown in ["NONE", "HS256", "Ed25519", "ML-DSA-87", ""] {
        let mut value = serde_json::to_value(&signed).unwrap();
        value["signature_algorithm"] = serde_json::Value::String(unknown.to_string());
        let raw = serde_json::to_string(&value).unwrap();
        assert!(
            serde_json::from_str::<SignedAuditSnapshot>(&raw).is_err(),
            "unknown signature_algorithm {unknown:?} must be rejected"
        );
    }
}

/// 非レガシーアルゴリズムは `signature_payload()` に `alg=<name>` をバインドしてドメイン分離する。
#[test]
fn signature_payload_domain_separates_non_legacy_algorithms() {
    let (private_pem, _) = test_key_pair();
    let entries = build_chained_entries(1);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let rs256 = resign(entries, merkle_root_of(&hashes), &private_pem);

    let mut ml_dsa = rs256.clone();
    ml_dsa.signature_algorithm = AuditSignatureAlgorithm::MlDsa65;
    assert_ne!(rs256.signature_payload(), ml_dsa.signature_payload());
    assert!(
        String::from_utf8(ml_dsa.signature_payload())
            .unwrap()
            .starts_with("OPENILLUSTRATION_AUDIT_EXPORT_V3\0alg=ML-DSA-65\0")
    );

    let mut rs256_masked = rs256;
    rs256_masked.reasons_masked = true;
    let mut ml_dsa_masked = rs256_masked.clone();
    ml_dsa_masked.signature_algorithm = AuditSignatureAlgorithm::MlDsa65;
    assert_ne!(
        rs256_masked.signature_payload(),
        ml_dsa_masked.signature_payload()
    );
    assert!(
        String::from_utf8(ml_dsa_masked.signature_payload())
            .unwrap()
            .contains("\x00alg=ML-DSA-65\x003\x00masked\x00")
    );
}

/// reasons_masked=true なのに平文 reason が残るスナップショットは署名時に拒否する。
#[test]
fn sign_audit_snapshot_rejects_plaintext_reason_when_masked() {
    let (private_pem, _) = test_key_pair();
    let entries = build_chained_entries(2);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let mut snapshot = SignedAuditSnapshot {
        version: AUDIT_SNAPSHOT_VERSION,
        signature_algorithm: AuditSignatureAlgorithm::default(),
        reasons_masked: true,
        entries,
        governance_entries: Vec::new(),
        merkle_root: merkle_root_of(&hashes),
        signature: String::new(),
    };
    assert!(
        snapshot
            .entries
            .iter()
            .any(|entry| !reason_is_masked(&entry.reason)),
        "control: plaintext reasons must be present for this check"
    );

    let error = sign_audit_snapshot(&snapshot, &private_pem)
        .expect_err("plaintext reason with reasons_masked=true must be rejected");
    assert!(
        matches!(&error, ForensicError::InvalidSignature(message)
            if message.contains("reasons_masked=true") && message.contains("log_id=1")),
        "expected masked-flag inconsistency error, got {error:?}"
    );

    // 対照: mask_reason でマスクし直せば署名でき、連鎖検証も通る。
    // entry_hash は据え置き（reasons_masked=true では再計算しない）。
    for entry in &mut snapshot.entries {
        entry.reason = mask_reason(&entry.reason, false);
    }
    snapshot.signature =
        sign_audit_snapshot(&snapshot, &private_pem).expect("masked reasons must be signable");
    assert!(snapshot.verify_chain().is_ok());

    // 空文字（mask_reason("") の結果）も正当なマスク済み値として受理する。
    let mut empty_reason = snapshot.clone();
    empty_reason.entries[1].reason = String::new();
    empty_reason.signature = String::new();
    assert!(sign_audit_snapshot(&empty_reason, &private_pem).is_ok());
}

/// 監査対象 4: verify_hash は保存済み entry_hash と v2 再計算値の一致だけを判定する。
#[test]
fn audit_snapshot_entry_verify_hash_accepts_match_and_rejects_mismatch() {
    let entries = build_chained_entries(1);
    let entry = &entries[0];
    assert!(
        entry.verify_hash(),
        "control: freshly built entry must match"
    );

    let mut tampered = entry.clone();
    tampered.reason = "tampered reason".into();
    assert!(
        !tampered.verify_hash(),
        "changed reason must invalidate the stored hash"
    );

    let mut wrong_hash = entry.clone();
    wrong_hash.entry_hash = "0".repeat(64);
    assert!(
        !wrong_hash.verify_hash(),
        "wrong stored hash must be rejected"
    );

    // v1 ハッシュ（区切りなし連結）を入れても v2 検証では受理されない。
    let mut v1_hash = entry.clone();
    let log = AuditLogEntry {
        log_id: Some(entry.log_id),
        cid: entry.cid.clone(),
        old_status: entry.old_status.clone(),
        new_status: entry.new_status.clone(),
        changed_by: entry.changed_by.clone(),
        reason: entry.reason.clone(),
        previous_log_hash: entry.previous_log_hash.clone(),
    };
    v1_hash.entry_hash = log.calculate_hash();
    assert!(
        !v1_hash.verify_hash(),
        "v1 hash must not satisfy v2 verification"
    );
}

/// 正常系（未マスク版）: 署名・連鎖・連番・Merkle root がすべて有効なら受理する。
#[test]
fn verify_chain_accepts_valid_unmasked_snapshot() {
    let (private_pem, public_der) = test_key_pair();
    let entries = build_chained_entries(3);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let snapshot = resign(entries, merkle_root_of(&hashes), &private_pem);

    assert_signature_is_valid(&snapshot, &public_der);
    assert!(
        snapshot.verify_chain().is_ok(),
        "valid unmasked chain must be accepted"
    );
    assert!(verify_audit_snapshot(&snapshot, &public_der).is_ok());
}

/// 連番飛ばし: 再署名で署名は有効なまま、verify_chain が non-contiguous で拒否する。
#[test]
fn verify_chain_rejects_log_id_gap_with_valid_signature() {
    let (private_pem, public_der) = test_key_pair();
    let mut entries = build_chained_entries(3);
    entries.remove(1); // log_id=2 を欠落させ [1, 3] にする
    assert_eq!(
        entries.iter().map(|entry| entry.log_id).collect::<Vec<_>>(),
        vec![1, 3]
    );
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    // Merkle root は欠落後の entry_hash 列に一致させておき、
    // 連番エラーが Merkle root 不一致にマスクされないようにする。
    let snapshot = resign(entries, merkle_root_of(&hashes), &private_pem);

    assert_signature_is_valid(&snapshot, &public_der);
    assert_chain_error(&snapshot, "non-contiguous log_id: expected 2, got 3");
    assert!(verify_audit_snapshot(&snapshot, &public_der).is_err());
}

/// 連鎖改ざん: previous_log_hash を壊しても entry_hash を再計算して再署名すれば
/// 署名は有効だが、verify_chain が chain mismatch で拒否する。
#[test]
fn verify_chain_rejects_broken_previous_hash_with_valid_signature() {
    let (private_pem, public_der) = test_key_pair();
    let mut entries = build_chained_entries(2);
    entries[1].previous_log_hash = "BROKEN_PREVIOUS_HASH".into();
    refresh_entry_hash(&mut entries[1]); // verify_hash を通す
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let snapshot = resign(entries, merkle_root_of(&hashes), &private_pem);

    assert!(
        snapshot.entries[1].verify_hash(),
        "前提: entry_hash は再計算済みで署名も有効"
    );
    assert_signature_is_valid(&snapshot, &public_der);
    assert_chain_error(&snapshot, "chain mismatch at log_id=2");
    assert!(verify_audit_snapshot(&snapshot, &public_der).is_err());
}

/// Merkle root 改ざん: 再署名で署名は有効なまま、verify_chain が
/// Merkle root mismatch で拒否する。
#[test]
fn verify_chain_rejects_broken_merkle_root_with_valid_signature() {
    let (private_pem, public_der) = test_key_pair();
    let entries = build_chained_entries(2);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let original_root = merkle_root_of(&hashes);
    let wrong_root = if original_root == "b".repeat(64) {
        "c".repeat(64)
    } else {
        "b".repeat(64)
    };
    let snapshot = resign(entries, wrong_root, &private_pem);

    assert_signature_is_valid(&snapshot, &public_der);
    assert_chain_error(&snapshot, "Merkle root mismatch");
    assert!(verify_audit_snapshot(&snapshot, &public_der).is_err());
}

/// verify_chain を単体で呼んでも未サポート版は拒否される。
#[test]
fn verify_chain_rejects_unsupported_version() {
    let (private_pem, _) = test_key_pair();
    let entries = build_chained_entries(1);
    let hashes: Vec<String> = entries
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let valid = resign(entries, merkle_root_of(&hashes), &private_pem);
    assert!(
        valid.verify_chain().is_ok(),
        "control: v3 chain must be valid"
    );

    for version in [0, 2, AUDIT_SNAPSHOT_VERSION + 1, 999] {
        let mut snapshot = valid.clone();
        snapshot.version = version;
        assert_chain_error(&snapshot, "unsupported audit snapshot version");
    }
}

#[test]
fn audit_hash_v2_separates_ambiguous_field_boundaries() {
    let base = AuditLogEntry {
        log_id: None,
        cid: "ab".into(),
        old_status: "c".into(),
        new_status: "Approved".into(),
        changed_by: "user".into(),
        reason: "r".into(),
        previous_log_hash: "GENESIS_HASH".into(),
    };
    let shifted = AuditLogEntry {
        cid: "a".into(),
        old_status: "bc".into(),
        ..base.clone()
    };
    assert_eq!(
        base.calculate_hash(),
        shifted.calculate_hash(),
        "v1 must remain reproducible for existing databases"
    );
    assert_ne!(
        base.calculate_hash_v2(),
        shifted.calculate_hash_v2(),
        "v2 must disambiguate field boundaries"
    );
    assert_eq!(base.calculate_hash_v2(), base.calculate_hash_v2());
}

#[test]
fn audit_chain_digest_is_stable_and_ordered() {
    let entries = sample_hashes();
    let first = compute_audit_chain_digest(&entries).unwrap();
    let second = compute_audit_chain_digest(&entries).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.count, 4);
    assert_eq!(first.first_log_id, Some(1));
    assert_eq!(first.last_log_id, Some(4));
    assert_eq!(first.root_hash.len(), 64);

    let mut reversed = entries;
    reversed.reverse();
    assert!(compute_audit_chain_digest(&reversed).is_err());
}

#[test]
fn audit_chain_digest_detects_gaps_and_truncation() {
    let entries = sample_hashes();
    let full = compute_audit_chain_digest(&entries).unwrap();
    let truncated = compute_audit_chain_digest(&entries[..3]).unwrap();
    assert_ne!(full.root_hash, truncated.root_hash);

    let mut with_gap = entries;
    with_gap.remove(1);
    assert!(compute_audit_chain_digest(&with_gap).is_err());
}

#[test]
fn audit_chain_digest_rejects_invalid_hash() {
    let mut entries = sample_hashes();
    entries[0].1 = "not-a-hash".to_string();
    assert!(compute_audit_chain_digest(&entries).is_err());
    let empty = compute_audit_chain_digest(&[]).unwrap();
    assert_eq!(empty.count, 0);
    assert_eq!(empty.first_log_id, None);
    assert_eq!(empty.last_log_id, None);
}

// ---- CID 厳密検証 (is_valid_cid) ----
