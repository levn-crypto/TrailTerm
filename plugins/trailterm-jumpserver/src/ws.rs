//! Pure-Rust RFC 6455 WebSocket server (loopback UI) & client (outbound JumpServer KoKo WSS).
//! Zero external WebSocket crates; `#![forbid(unsafe_code)]`; bounded frames & CSPRNG masking.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_WS_FRAME: usize = 512 * 1024;

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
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
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn accept_key(sec_ws_key: &str) -> String {
    let mut input = Vec::with_capacity(sec_ws_key.len() + WS_GUID.len());
    input.extend_from_slice(sec_ws_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    B64.encode(sha1_digest(&input))
}

pub fn random_ws_key() -> String {
    let mut raw = [0u8; 16];
    let _ = SystemRandom::new().fill(&mut raw);
    B64.encode(raw)
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    opcode: u8,
    payload: &[u8],
    mask_client: bool,
) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(14);
    header.push(0x80 | (opcode & 0x0F));
    let mask_bit = if mask_client { 0x80 } else { 0x00 };
    let len = payload.len();
    if len < 126 {
        header.push(mask_bit | (len as u8));
    } else if len <= 65535 {
        header.push(mask_bit | 126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(mask_bit | 127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if mask_client {
        let mut mask = [0u8; 4];
        let _ = SystemRandom::new().fill(&mut mask);
        header.extend_from_slice(&mask);
        let mut masked = payload.to_vec();
        for (i, b) in masked.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        w.write_all(&header).await?;
        w.write_all(&masked).await?;
    } else {
        w.write_all(&header).await?;
        w.write_all(payload).await?;
    }
    w.flush().await
}

/// Reads one RFC 6455 frame, coalescing fragmented messages up to `MAX_WS_FRAME`.
pub async fn read_frame<R: AsyncRead + Unpin>(
    r: &mut R,
    require_mask: bool,
) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut message_opcode = 0u8;
    let mut acc = Vec::new();
    loop {
        let mut hdr = [0u8; 2];
        if r.read_exact(&mut hdr).await.is_err() {
            return Ok(None);
        }
        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        if require_mask && !masked {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unmasked client frame",
            ));
        }
        let len_code = (hdr[1] & 0x7F) as u64;
        let payload_len = if len_code < 126 {
            len_code as usize
        } else if len_code == 126 {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).await?;
            u16::from_be_bytes(b) as usize
        } else {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).await?;
            let v = u64::from_be_bytes(b);
            if v > MAX_WS_FRAME as u64 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "ws frame too large",
                ));
            }
            v as usize
        };
        if acc.len() + payload_len > MAX_WS_FRAME {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "ws message too large",
            ));
        }
        let mut mask = [0u8; 4];
        if masked {
            r.read_exact(&mut mask).await?;
        }
        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            r.read_exact(&mut payload).await?;
            if masked {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i % 4];
                }
            }
        }
        // Control frames (ping/pong/close) are never fragmented
        if opcode >= 0x8 {
            return Ok(Some((opcode, payload)));
        }
        if opcode != 0x0 {
            message_opcode = opcode;
        }
        acc.extend_from_slice(&payload);
        if fin {
            return Ok(Some((message_opcode, acc)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_key_matches_spec() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
