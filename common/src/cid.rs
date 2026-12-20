/// base58btc アルファベット（CIDv0 で使用）。
pub(crate) const BASE58_BTC_ALPHABET: &[u8; 58] =
    b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// RFC 4648 base32 の小文字アルファベット（パディング無しの CIDv1 で使用）。
const BASE32_LOWER_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// CID 文字列の受付上限。これを超える入力は解析前に拒否する。
const MAX_CID_LEN: usize = 128;

/// CID が仕様どおりの厳密な形式かどうかを判定する（外部依存なし）。
///
/// - CIDv0: `Qm` + base58btc 44 文字（全体で 46 文字）。文字列全体を base58btc
///   デコードすると 34 バイトの `0x12 0x20` + 32 バイト digest になること。
/// - CIDv1: `b` + パディング無し base32lower。デコード結果が
///   varint version=1 / codec=0x55(raw), 0x70(dag-pb), 0x71(dag-cbor) /
///   multihash=0x12(sha2-256) / digest 長 32 / 32 バイト digest で終わること。
///
/// 空文字・不正文字・上限超過・末尾の余りバイトはすべて拒否する。
/// digest の内容（元データとのハッシュ一致）は検証しない。
pub fn is_valid_cid(cid: &str) -> bool {
    if cid.is_empty() || cid.len() > MAX_CID_LEN {
        return false;
    }

    if cid.starts_with("Qm") {
        return cid.len() == 46
            && cid.as_bytes()[2..]
                .iter()
                .all(|byte| BASE58_BTC_ALPHABET.contains(byte))
            && decode_base58_btc(cid).is_some_and(|bytes| is_valid_v0_bytes(&bytes));
    }

    if let Some(body) = cid.strip_prefix('b') {
        return decode_base32_lower(body).is_some_and(|bytes| is_valid_v1_bytes(&bytes));
    }

    false
}

/// base58btc 文字列を自前でデコードする（外部依存なし）。
///
/// 先頭の `1` はゼロバイトとして扱う。不正文字が含まれる場合は `None`。
pub(crate) fn decode_base58_btc(input: &str) -> Option<Vec<u8>> {
    if input.is_empty() {
        return None;
    }

    let leading_zeros = input.bytes().take_while(|&byte| byte == b'1').count();
    // 数値部をリトルエンディアンで保持し、58 倍して桁を加えていく。
    // 46 文字でも高々 34 バイトなので、入力長 + 1 バイトで十分に収まる。
    let mut magnitude = Vec::with_capacity(input.len() + 1);
    for &ch in input.as_bytes() {
        let digit = BASE58_BTC_ALPHABET.iter().position(|&c| c == ch)? as u16;
        let mut carry = digit;
        for byte in &mut magnitude {
            let value = u16::from(*byte) * 58 + carry;
            *byte = value as u8;
            carry = value >> 8;
        }
        while carry > 0 {
            magnitude.push(carry as u8);
            carry >>= 8;
        }
    }

    let mut decoded = Vec::with_capacity(leading_zeros + magnitude.len());
    decoded.resize(leading_zeros, 0);
    // magnitude はリトルエンディアンなので、base58 の桁順（ビッグエンディアン）に直す。
    decoded.extend(magnitude.iter().rev());
    Some(decoded)
}

/// CIDv0 のデコード済みバイト列が sha2-256 / 32 バイト digest の multihash か判定する。
pub(crate) fn is_valid_v0_bytes(bytes: &[u8]) -> bool {
    bytes.len() == 34 && bytes.starts_with(&[0x12u8, 0x20])
}

/// パディング無し base32lower をデコードする。
/// 不正文字・非正規の末尾ビット・途中で切れた文字列は拒否する。
pub(crate) fn decode_base32_lower(input: &str) -> Option<Vec<u8>> {
    if input.is_empty() {
        return None;
    }

    let mut decoded = Vec::with_capacity(input.len() * 5 / 8);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &ch in input.as_bytes() {
        let value = BASE32_LOWER_ALPHABET.iter().position(|&c| c == ch)? as u32;
        acc = (acc << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            decoded.push((acc >> bits) as u8);
        }
    }

    // 残りビットが 5 以上だと 1 バイトに足りない（文字数 mod 8 が 1/3/6）。
    if bits >= 5 {
        return None;
    }
    // パディングに相当する末尾ビットは 0 でなければ非正規表現として拒否する。
    if bits > 0 && acc & ((1u32 << bits) - 1) != 0 {
        return None;
    }

    Some(decoded)
}

/// CIDv1 のデコード済みバイト列が、許可された形かどうかを判定する。
fn is_valid_v1_bytes(bytes: &[u8]) -> bool {
    let mut pos = 0;

    let Some(version) = read_varint(bytes, &mut pos) else {
        return false;
    };
    if version != 1 {
        return false;
    }

    let Some(codec) = read_varint(bytes, &mut pos) else {
        return false;
    };
    if codec != 0x55 && codec != 0x70 && codec != 0x71 {
        return false;
    }

    let Some(hash_code) = read_varint(bytes, &mut pos) else {
        return false;
    };
    if hash_code != 0x12 {
        return false;
    }

    let Some(digest_len) = read_varint(bytes, &mut pos) else {
        return false;
    };
    if digest_len != 32 {
        return false;
    }

    // read_varint は読み取った分しか pos を進めないため、ここでは pos <= bytes.len()。
    // digest の後ろに余りバイトがあってはならない。
    bytes.len() - pos == 32
}

/// 符号なし LEB128 (varint) を 1 つ読み、位置を進める。
/// 10 バイト超・u64 オーバーフロー・非最小表現は拒否する。
fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value: u64 = 0;
    let mut shift: u32 = 0;
    let mut count = 0;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        count += 1;
        if count > 10 {
            return None;
        }
        let payload = (byte & 0x7f) as u64;
        if shift == 63 && payload > 1 {
            return None;
        }
        value |= payload << shift;
        if byte & 0x80 == 0 {
            // 複数バイトで 0 を表す等非最小表現は受け付けない。
            if count > 1 && payload == 0 {
                return None;
            }
            return Some(value);
        }
        shift += 7;
    }
}
