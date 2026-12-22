//! Pure-Rust crypto helpers (MD5, SHA-1, HMAC/PBKDF2-SHA-256, Base64, RSA-OAEP-SHA1)
//! used exclusively for PostgreSQL & MySQL wire authentication with zero extra crates.

use ae_domain::sha256::{hex_lower, sha256_bytes};

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { B64_TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64_TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            _ => return Err("无效的 Base64 字符".to_string()),
        };
        vals.push(v);
    }
    if vals.len() % 4 != 0 {
        return Err("Base64 长度无效".to_string());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.chunks_exact(4) {
        let n0 = chunk[0] as u32;
        let n1 = chunk[1] as u32;
        if n0 == 64 || n1 == 64 {
            return Err("Base64 填充位置错误".to_string());
        }
        out.push(((n0 << 2) | (n1 >> 4)) as u8);
        if chunk[2] != 64 {
            let n2 = chunk[2] as u32;
            out.push((((n1 & 0x0f) << 4) | (n2 >> 2)) as u8);
            if chunk[3] != 64 {
                let n3 = chunk[3] as u32;
                out.push((((n2 & 0x03) << 6) | n3) as u8);
            }
        }
    }
    Ok(out)
}

pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
        5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    hex_lower(&out)
}

pub fn sha1_bytes(data: &[u8]) -> [u8; 20] {
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (
        0x67452301u32,
        0xefcdab89u32,
        0x98badcfeu32,
        0x10325476u32,
        0xc3d2e1f0u32,
    );
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdcu32),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let digest = sha256_bytes(key);
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = k_block[i] ^ 0x36;
        opad[i] = k_block[i] ^ 0x5c;
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha256_bytes(&inner);

    let mut outer = Vec::with_capacity(64 + 32);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha256_bytes(&outer)
}

pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut salt_block = Vec::with_capacity(salt.len() + 4);
    salt_block.extend_from_slice(salt);
    salt_block.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac_sha256(password, &salt_block);
    let mut out = u;
    for _ in 1..iterations {
        u = hmac_sha256(password, &u);
        for i in 0..32 {
            out[i] ^= u[i];
        }
    }
    out
}

pub fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    let db = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
    db.query_row("SELECT randomblob(?1)", [len as i64], |r| r.get::<_, Vec<u8>>(0))
        .map_err(|e| format!("随机数生成失败: {e}"))
}

fn read_der_tlv(buf: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    if buf.len() < 2 {
        return Err("DER 结构截断".to_string());
    }
    let tag = buf[0];
    let (len, hdr) = if buf[1] & 0x80 == 0 {
        (buf[1] as usize, 2usize)
    } else {
        let count = (buf[1] & 0x7f) as usize;
        if count == 0 || count > 4 || buf.len() < 2 + count {
            return Err("DER 长度字段无效".to_string());
        }
        let mut l = 0usize;
        for &b in &buf[2..2 + count] {
            l = (l << 8) | (b as usize);
        }
        (l, 2 + count)
    };
    if buf.len() < hdr + len {
        return Err("DER 内容长度越界".to_string());
    }
    Ok((tag, &buf[hdr..hdr + len], &buf[hdr + len..]))
}

fn parse_rsa_public_key_pem(pem: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let clean = pem.trim_end_matches('\0');
    let body: String = clean
        .lines()
        .map(|l| l.trim().trim_end_matches('\0'))
        .filter(|l| !l.is_empty() && !l.starts_with("-----"))
        .collect();
    let der = base64_decode(&body)?;
    let (t1, seq1, _) = read_der_tlv(&der)?;
    if t1 != 0x30 {
        return Err("RSA 公钥不是有效 SEQUENCE".to_string());
    }
    let (t2, _v2, rest) = read_der_tlv(seq1)?;
    let rsa_seq = if t2 == 0x30 {
        // SubjectPublicKeyInfo: AlgorithmIdentifier + BIT STRING
        let (tb, bits, _) = read_der_tlv(rest)?;
        if tb != 0x03 || bits.is_empty() {
            return Err("SPKI BIT STRING 无效".to_string());
        }
        let (tr, inner, _) = read_der_tlv(&bits[1..])?;
        if tr != 0x30 {
            return Err("RSA 公钥内部结构无效".to_string());
        }
        inner
    } else if t2 == 0x02 {
        // PKCS#1 RSAPublicKey directly
        seq1
    } else {
        return Err("未知的 RSA 公钥格式".to_string());
    };
    let (tn, n_raw, after_n) = read_der_tlv(rsa_seq)?;
    let (te, e_raw, _) = read_der_tlv(after_n)?;
    if tn != 0x02 || te != 0x02 {
        return Err("RSA 公钥缺少模数或指数".to_string());
    }
    let strip = |b: &[u8]| b.iter().copied().skip_while(|&x| x == 0).collect::<Vec<u8>>();
    Ok((strip(n_raw), strip(e_raw)))
}

fn mgf1_sha1(seed: &[u8], out_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_len);
    let mut counter = 0u32;
    while out.len() < out_len {
        let mut buf = Vec::with_capacity(seed.len() + 4);
        buf.extend_from_slice(seed);
        buf.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&sha1_bytes(&buf));
        counter += 1;
    }
    out.truncate(out_len);
    out
}

pub fn rsa_oaep_sha1_encrypt_pem(pem: &str, msg: &[u8]) -> Result<Vec<u8>, String> {
    let (n_bytes, e_bytes) = parse_rsa_public_key_pem(pem)?;
    let k = n_bytes.len();
    let h_len = 20usize;
    if k < 2 * h_len + 2 || msg.len() > k - 2 * h_len - 2 {
        return Err("RSA-OAEP 明文超长".to_string());
    }
    let l_hash = sha1_bytes(b"");
    let mut db = Vec::with_capacity(k - h_len - 1);
    db.extend_from_slice(&l_hash);
    db.resize(k - msg.len() - 2 * h_len - 2 + h_len, 0);
    db.push(0x01);
    db.extend_from_slice(msg);
    let seed = random_bytes(h_len)?;
    let db_mask = mgf1_sha1(&seed, db.len());
    let masked_db: Vec<u8> = db.iter().zip(db_mask.iter()).map(|(a, b)| a ^ b).collect();
    let seed_mask = mgf1_sha1(&masked_db, h_len);
    let masked_seed: Vec<u8> = seed.iter().zip(seed_mask.iter()).map(|(a, b)| a ^ b).collect();
    let mut em = Vec::with_capacity(k);
    em.push(0x00);
    em.extend_from_slice(&masked_seed);
    em.extend_from_slice(&masked_db);
    let c = big_powmod(&em, &e_bytes, &n_bytes);
    Ok(big_pad_be(&c, k))
}

fn big_trim(a: &mut Vec<u32>) {
    while a.last() == Some(&0) {
        a.pop();
    }
}

fn big_from_be(bytes: &[u8]) -> Vec<u32> {
    let mut limbs = Vec::with_capacity(bytes.len().div_ceil(4));
    for chunk in bytes.rchunks(4) {
        let mut v = 0u32;
        for &b in chunk {
            v = (v << 8) | (b as u32);
        }
        limbs.push(v);
    }
    big_trim(&mut limbs);
    limbs
}

fn big_to_be(limbs: &[u32]) -> Vec<u8> {
    if limbs.is_empty() {
        return vec![0];
    }
    let mut out = Vec::with_capacity(limbs.len() * 4);
    for &w in limbs.iter().rev() {
        out.extend_from_slice(&w.to_be_bytes());
    }
    let first = out.iter().position(|&b| b != 0).unwrap_or(out.len() - 1);
    out[first..].to_vec()
}

fn big_pad_be(bytes: &[u8], len: usize) -> Vec<u8> {
    if bytes.len() >= len {
        return bytes[bytes.len() - len..].to_vec();
    }
    let mut out = vec![0u8; len - bytes.len()];
    out.extend_from_slice(bytes);
    out
}

fn big_cmp(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| {
        for (x, y) in a.iter().rev().zip(b.iter().rev()) {
            let ord = x.cmp(y);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        std::cmp::Ordering::Equal
    })
}

fn big_sub_in_place(a: &mut Vec<u32>, b: &[u32]) {
    let mut borrow = 0u64;
    for (i, slot) in a.iter_mut().enumerate() {
        let av = *slot as u64;
        let bv = b.get(i).copied().unwrap_or(0) as u64 + borrow;
        if av >= bv {
            *slot = (av - bv) as u32;
            borrow = 0;
        } else {
            *slot = ((1u64 << 32) + av - bv) as u32;
            borrow = 1;
        }
    }
    big_trim(a);
}

fn big_mul(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &av) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &bv) in b.iter().enumerate() {
            let sum = out[i + j] as u64 + (av as u64) * (bv as u64) + carry;
            out[i + j] = sum as u32;
            carry = sum >> 32;
        }
        out[i + b.len()] = (out[i + b.len()] as u64 + carry) as u32;
    }
    big_trim(&mut out);
    out
}

fn big_shl1_add_bit(a: &mut Vec<u32>, bit: u32) {
    let mut carry = bit;
    for w in a.iter_mut() {
        let next_carry = *w >> 31;
        *w = (*w << 1) | carry;
        carry = next_carry;
    }
    if carry != 0 {
        a.push(carry);
    }
}

fn big_rem(a: &[u32], m: &[u32]) -> Vec<u32> {
    if m.is_empty() || big_cmp(a, m) == std::cmp::Ordering::Less {
        return a.to_vec();
    }
    let mut rem = Vec::with_capacity(m.len() + 1);
    for &w in a.iter().rev() {
        for bit_idx in (0..32).rev() {
            let bit = (w >> bit_idx) & 1;
            big_shl1_add_bit(&mut rem, bit);
            if big_cmp(&rem, m) != std::cmp::Ordering::Less {
                big_sub_in_place(&mut rem, m);
            }
        }
    }
    rem
}

fn big_powmod(base_be: &[u8], exp_be: &[u8], mod_be: &[u8]) -> Vec<u8> {
    let m = big_from_be(mod_be);
    let mut base = big_rem(&big_from_be(base_be), &m);
    let mut res = vec![1u32];
    for &byte in exp_be.iter().rev() {
        for bit in 0..8 {
            if (byte >> bit) & 1 == 1 {
                let prod = big_mul(&res, &base);
                res = big_rem(&prod, &m);
            }
            let sq = big_mul(&base, &base);
            base = big_rem(&sq, &m);
        }
    }
    big_to_be(&res)
}
