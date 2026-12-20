use super::*;
use crate::audit::reason_is_masked;
use crate::cid::{BASE58_BTC_ALPHABET, decode_base32_lower, decode_base58_btc, is_valid_v0_bytes};

#[test]
fn mask_reason_hides_content_by_default() {
    assert_eq!(mask_reason("secret details", false), "[redacted:14 bytes]");
    assert_eq!(mask_reason("", false), "");
    assert_eq!(mask_reason("secret details", true), "secret details");
}

#[test]
fn reason_is_masked_accepts_only_canonical_masked_form() {
    // (a) mask_reason の出力はマスク済みと判定される。
    assert!(reason_is_masked(&mask_reason("secret", false)));
    // (b) 正規形 `[redacted:<digits> bytes]` はマスク済み。
    assert!(reason_is_masked("[redacted:123 bytes]"));
    // (c) 数字部が整数でない場合は平文扱い。
    assert!(!reason_is_masked("[redacted:not-a-number bytes]"));
    // (d) 正規形に平文が続く場合は平文扱い（prefix 一致だけでは誤判定する）。
    assert!(!reason_is_masked("[redacted:12 bytes] and more plaintext"));
    // (e) 末尾の ` bytes]` が欠落する場合は平文扱い。
    assert!(!reason_is_masked("[redacted:12 bytes"));
    // 空文字（mask_reason("") の結果）と include=true の平文も区別する。
    assert!(reason_is_masked(""));
    assert!(!reason_is_masked(&mask_reason("secret", true)));
}

#[test]
fn summarize_reason_keeps_empty_and_short_text() {
    assert_eq!(summarize_reason(""), "");
    assert_eq!(summarize_reason("short reason"), "short reason");
    assert_eq!(summarize_reason("日本語の理由"), "日本語の理由");
    // 3 桁の数字は PII ではないため保持する。
    assert_eq!(summarize_reason("code 123"), "code 123");
}

#[test]
fn summarize_reason_truncates_at_char_boundary() {
    let exactly_120 = "a".repeat(120);
    assert_eq!(summarize_reason(&exactly_120), exactly_120);

    let over_120 = "a".repeat(121);
    assert_eq!(summarize_reason(&over_120), "a".repeat(119) + "…");

    // マルチバイト文字の途中で切らず、文字数ベースで詰める。
    let jp = "あ".repeat(121);
    assert_eq!(summarize_reason(&jp), "あ".repeat(119) + "…");
    let mixed = "あい".repeat(60) + "x"; // 121 Unicode 文字 / 241 bytes
    let summarized = summarize_reason(&mixed);
    assert_eq!(summarized.chars().count(), 120);
    assert_eq!(summarized, "あい".repeat(59) + "あ" + "…");
    assert!(summarized.ends_with('…'));
}

#[test]
fn summarize_reason_redacts_pii() {
    assert_eq!(
        summarize_reason("mail: user@example.com"),
        "mail: [redacted]"
    );
    assert_eq!(summarize_reason("card 1234567812345678"), "card [redacted]");
    assert_eq!(
        summarize_reason("see https://example.com/a"),
        "see [redacted]"
    );
    assert_eq!(summarize_reason("http://example.com"), "[redacted]");
    assert_eq!(
        summarize_reason("連絡先 foo@bar.jp 電話 09012345678"),
        "連絡先 [redacted] 電話 [redacted]"
    );
    // 4 桁ちょうどを検出する（`>=4` を `>=5` にする mutation を弾く）。
    assert_eq!(summarize_reason("1234"), "[redacted]");
    // 3 桁は PII ではないので残る。
    assert_eq!(summarize_reason("123"), "123");
}

#[test]
fn summarize_reason_redacts_additional_pii_patterns() {
    // 括弧で始まる URL（トークン内の `://` を検出）。
    assert_eq!(summarize_reason("url(https://x)"), "[redacted]");
    // スキーム無し URL。
    assert_eq!(summarize_reason("www.example.com"), "[redacted]");
    // IPv4 らしいドット区切り（各セグメントが 4 桁未満でも検出）。
    assert_eq!(summarize_reason("10.0.0.1"), "[redacted]");
    // 全角（Unicode）数字の電話番号。
    assert_eq!(summarize_reason("０９０１２３４５６７８"), "[redacted]");
    // 複合ケース: 各パターンと非 PII（3 桁数字）が混在しても個別に置換される。
    assert_eq!(
        summarize_reason(
            "連絡先 foo@bar.jp IP 10.0.0.1 site www.example.com ref url(https://x) tel ０９０１２３４５６７８ code 123"
        ),
        "連絡先 [redacted] IP [redacted] site [redacted] ref [redacted] tel [redacted] code 123"
    );
}

#[test]
fn summarize_reason_respects_limit_after_redaction() {
    let text = format!("{} user@example.com", "a".repeat(110));
    let summarized = summarize_reason(&text);
    assert_eq!(summarized.chars().count(), 120);
    assert!(summarized.ends_with('…'));
    assert!(!summarized.contains("example.com"));
}

/// リポジトリ内の監査ログ例にも登場する既知の CIDv1。
const VALID_CIDV1: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

/// テスト用: バイト列をパディング無し base32lower に符号化する。
fn encode_base32_lower(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut encoded = String::new();
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in bytes {
        acc = (acc << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            encoded.push(ALPHABET[((acc >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        encoded.push(ALPHABET[((acc << (5 - bits)) & 0x1f) as usize] as char);
    }
    encoded
}

/// テスト用: version=1 / mh=0x12 / digest 長 32 の 36 バイト列を作る。
fn v1_bytes(codec: u8) -> Vec<u8> {
    let mut raw = vec![1, codec, 0x12, 32];
    raw.extend(core::array::from_fn::<u8, 32, _>(|i| i as u8));
    raw
}

fn cid_from_bytes(raw: &[u8]) -> String {
    format!("b{}", encode_base32_lower(raw))
}

#[test]
fn is_valid_cid_accepts_known_cidv0() {
    // 使用前に前提を自前で検証する（46 文字 / Qm / 残り 44 文字が base58btc）。
    const CIDV0: &str = "QmYwAPJzv5CZsnAzt8auVZRn6PqfrJxkNyUdxuWz5AXQfD";
    assert_eq!(CIDV0.len(), 46);
    assert!(CIDV0.starts_with("Qm"));
    assert!(
        CIDV0.as_bytes()[2..]
            .iter()
            .all(|byte| BASE58_BTC_ALPHABET.contains(byte))
    );
    // 全体を base58btc デコードすると sha2-256 multihash（34 バイト）になる。
    let decoded = decode_base58_btc(CIDV0).expect("known CIDv0 must decode");
    assert_eq!(decoded.len(), 34);
    assert_eq!(&decoded[..2], &[0x12, 0x20]);
    assert!(is_valid_cid(CIDV0));
}

/// prefix チェックを外す mutation を検出するためのテスト。
/// `Qm` + `1`×44 は 34 バイトにデコードされるが、先頭が 0x12 0x1e で不正。
#[test]
fn is_valid_cid_rejects_cidv0_with_wrong_multihash_prefix() {
    let bad = format!("Qm{}", "1".repeat(44));
    let decoded = decode_base58_btc(&bad).expect("must decode to 34 bytes");
    assert_eq!(decoded.len(), 34, "test precondition: length check passes");
    assert_ne!(
        &decoded[..2],
        &[0x12, 0x20],
        "test precondition: wrong prefix"
    );
    assert!(
        !is_valid_cid(&bad),
        "base58 string without sha2-256 prefix must be rejected"
    );
}

/// デコード長が 34 バイトでない CIDv0 は拒否される。
#[test]
fn is_valid_cid_rejects_cidv0_with_wrong_decoded_length() {
    // デコード済みバイト列そのものを判定するヘルパーを直接叩く。
    assert!(!is_valid_v0_bytes(&[]));
    assert!(!is_valid_v0_bytes(&[0x12, 0x20]));
    let short = [0x12, 0x20]
        .into_iter()
        .chain([0u8; 31])
        .collect::<Vec<_>>();
    assert_eq!(short.len(), 33);
    assert!(!is_valid_v0_bytes(&short));
    let long = [0x12, 0x20]
        .into_iter()
        .chain([0u8; 33])
        .collect::<Vec<_>>();
    assert_eq!(long.len(), 35);
    assert!(!is_valid_v0_bytes(&long));

    // Qm 文字列側の長さガードも残っている。
    assert!(!is_valid_cid(&format!("Qm{}", "1".repeat(43))));
    assert!(!is_valid_cid(&format!("Qm{}", "1".repeat(45))));
}

#[test]
fn is_valid_cid_accepts_known_cidv1() {
    // デコード結果が version=1 / dag-pb / sha2-256 / digest 32 バイトであることを確認。
    let decoded = decode_base32_lower(&VALID_CIDV1[1..]).expect("known CIDv1 must decode");
    assert_eq!(decoded.len(), 36);
    assert_eq!(&decoded[..4], &[1, 0x70, 0x12, 32]);
    assert!(is_valid_cid(VALID_CIDV1));

    // raw codec (0x55) も許容される。
    let raw_cid = cid_from_bytes(&v1_bytes(0x55));
    assert!(
        is_valid_cid(&raw_cid),
        "raw CIDv1 must be accepted: {raw_cid}"
    );
}

/// dag-cbor codec (0x71) の CIDv1 も受理される（既存ヘルパーで自前構築）。
#[test]
fn is_valid_cid_accepts_dag_cbor_v1() {
    let dag_cbor_cid = cid_from_bytes(&v1_bytes(0x71));
    let decoded = decode_base32_lower(&dag_cbor_cid[1..]).expect("must decode");
    assert_eq!(decoded.len(), 36);
    assert_eq!(&decoded[..4], &[1, 0x71, 0x12, 32]);
    assert!(
        is_valid_cid(&dag_cbor_cid),
        "dag-cbor CIDv1 must be accepted: {dag_cbor_cid}"
    );
}

#[test]
fn is_valid_cid_rejects_invalid_plain_strings() {
    let mut invalid: Vec<String> = [
        "",
        "QmTestCID",
        "../etc/passwd",
        "?etc/passwd",
        "#etc/passwd",
        "/etc/passwd",
        "b",
        "b0189",
        "b!!!!",
        "aafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();

    // 区切り文字の混入（先頭・末尾）。
    for sep in ['?', '#', '/'] {
        invalid.push(format!("{sep}{VALID_CIDV1}"));
        invalid.push(format!("{VALID_CIDV1}{sep}"));
    }
    // base58 に存在しない文字。
    for bad in ['0', 'O', 'I', 'l'] {
        invalid.push(format!("Qm{}", bad.to_string().repeat(44)));
    }
    // 長さ違反（46 文字でない Qm / 上限 128 文字超）。
    // 47 文字の base58 文字列は上限ガードにマスクされず、CIDv0 の
    // ちょうど 46 文字というチェックだけが効くケースとして残す。
    invalid.push(format!("Qm{}", "a".repeat(44) + "x"));
    invalid.push(format!("{VALID_CIDV1}x"));
    invalid.push("b".to_string() + &"a".repeat(200));
    invalid.push("a".repeat(129));
    invalid.push("b".repeat(129));
    invalid.push("Qm".to_string() + &"a".repeat(127));
    invalid.push("Qm".to_string() + &"a".repeat(200));

    for cid in invalid {
        assert!(!is_valid_cid(&cid), "must reject {cid:?}");
    }
}

#[test]
fn is_valid_cid_rejects_wrong_v1_structure() {
    let mut cases: Vec<(&str, String)> = Vec::new();

    // 不正 version（version チェックの mutation を弾く）。
    for version in [0u8, 2, 0x7f] {
        let mut raw = v1_bytes(0x70);
        raw[0] = version;
        cases.push(("version", cid_from_bytes(&raw)));
    }
    // 不正 codec（raw(0x55)/dag-pb(0x70)/dag-cbor(0x71) 以外）。
    for codec in [0u8, 0x54, 0x72, 0x7f] {
        cases.push(("codec", cid_from_bytes(&v1_bytes(codec))));
    }
    // 不正 multihash code。
    let mut raw = v1_bytes(0x70);
    raw[2] = 0x13;
    cases.push(("multihash", cid_from_bytes(&raw)));
    // 不正 digest 長。
    for len in [0u8, 31, 33] {
        let mut raw = v1_bytes(0x70);
        raw[3] = len;
        cases.push(("digest_len", cid_from_bytes(&raw)));
    }
    // digest が 1 バイト足りない / 余分にある。
    let mut short = v1_bytes(0x70);
    short.pop();
    cases.push(("short digest", cid_from_bytes(&short)));
    let mut long = v1_bytes(0x70);
    long.push(0);
    cases.push(("trailing byte", cid_from_bytes(&long)));
    // 非最小 varint（version=1 を 0x81 0x00 で表現）。
    let mut non_minimal = vec![0x81, 0x00, 0x70, 0x12, 32];
    non_minimal.extend([0u8; 32]);
    cases.push(("non-minimal varint", cid_from_bytes(&non_minimal)));

    for (name, cid) in cases {
        assert!(!is_valid_cid(&cid), "{name} must be rejected: {cid}");
    }
}

#[test]
fn is_valid_cid_rejects_invalid_base32_and_noncanonical_padding() {
    let valid = cid_from_bytes(&v1_bytes(0x70));
    assert!(
        is_valid_cid(&valid),
        "control: generated CIDv1 must be valid"
    );

    // なお 'l' は base32lower の有効文字なのでここには含めない。
    for ch in ['0', '1', '8', '9', '=', 'A', 'O', 'I', '/', '?', '#'] {
        let mut broken = valid.clone();
        broken.replace_range(10..11, &ch.to_string());
        assert!(
            !is_valid_cid(&broken),
            "invalid base32 char {ch:?} must be rejected"
        );
    }

    // 末尾 2 ビットのパディングが 0 でない非正規 base32（'i'=8 の下位 2 ビットは 00、'j'=9 は 01）。
    let mut noncanonical = VALID_CIDV1.to_string();
    assert_eq!(noncanonical.pop(), Some('i'));
    noncanonical.push('j');
    assert!(!is_valid_cid(&noncanonical));
}
