#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::{Command, exit};

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
    0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
    0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
    0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
    0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

fn sha256_reader<R: Read>(mut r: R) -> std::io::Result<[u8; 32]> {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut buf = [0u8; 64];
    let mut len: u64 = 0;
    let mut filled = 0usize;
    let mut block = |b: &[u8; 64]| {
        let mut w = [0u32; 64];
        for (i, chunk) in b.chunks_exact(4).take(16).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = h[0];
        let mut b_ = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b_) ^ (a & c) ^ (b_ & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b_;
            b_ = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b_);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    };
    loop {
        let n = r.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        len = len.wrapping_add(n as u64);
        filled += n;
        if filled == 64 {
            block(&buf);
            filled = 0;
        }
    }
    let mut pad = [0u8; 128];
    let bit_len = len.wrapping_mul(8);
    let total = if filled < 56 { 64 } else { 128 };
    pad[..filled].copy_from_slice(&buf[..filled]);
    pad[filled] = 0x80;
    pad[total - 8..total].copy_from_slice(&bit_len.to_be_bytes());
    for chunk in pad[..total].chunks_exact(64) {
        let arr: [u8; 64] = chunk.try_into().unwrap_or([0u8; 64]);
        block(&arr);
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    Ok(out)
}

fn sha256_file(path: &Path) -> std::io::Result<[u8; 32]> {
    sha256_reader(File::open(path)?)
}

fn hex_of(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn main() {
    let archive = env::var("TRUNK_ARCHIVE").unwrap_or_default();
    let expected = env::var("TRUNK_SHA256").unwrap_or_default();
    let version = env::var("TRUNK_VERSION").unwrap_or_else(|_| "unknown".to_string());
    let version = if version.is_empty() {
        "unknown".to_string()
    } else {
        version
    };
    let extract_dir = env::var("TRUNK_EXTRACT_DIR").unwrap_or_default();

    if archive.is_empty() {
        eprintln!("TRUNK_ARCHIVE is not set.");
        exit(1);
    }
    if expected.len() != 64
        || !expected
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        eprintln!("TRUNK_SHA256 must be a 64-digit lowercase hex value.");
        exit(1);
    }
    let archive_path = Path::new(&archive);
    if !archive_path.is_file() {
        eprintln!("trunk archive is missing: {}", archive);
        exit(1);
    }

    let digest = match sha256_file(archive_path) {
        Ok(d) => hex_of(&d),
        Err(_) => String::new(),
    };
    if digest != expected {
        let _ = fs::remove_file(archive_path);
        eprintln!("trunk {} の sha256 が一致しない。", version);
        exit(1);
    }

    if !extract_dir.is_empty() {
        if fs::create_dir_all(&extract_dir).is_err() {
            eprintln!("failed to create extract directory: {}", extract_dir);
            exit(1);
        }
        let status = Command::new("tar")
            .args(["-xzf", &archive, "-C", &extract_dir, "trunk"])
            .status();
        match status {
            Ok(s) if s.success() => {}
            Ok(s) => exit(s.code().unwrap_or(1)),
            Err(_) => exit(1),
        }
    }
}
