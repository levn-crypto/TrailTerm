//! Minimal pure-Rust RFC 6455 WebSocket server for loopback SSH PTY streaming.
//! Zero external WebSocket crate dependencies; enforces strict frame size limits & client masking.

use crate::ssh_session::PtyCmd;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_WS_FRAME: usize = 256 * 1024;

/// Pure-Rust SHA-1 (RFC 3174) used solely for the RFC 6455 Sec-WebSocket-Accept handshake.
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

async fn write_frame<W: AsyncWriteExt + Unpin>(
    w: &mut W,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0F));
    let len = payload.len();
    if len < 126 {
        header.push(len as u8);
    } else if len <= 65535 {
        header.push(126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    w.write_all(&header).await?;
    w.write_all(payload).await?;
    w.flush().await
}

async fn read_client_frame<R: AsyncReadExt + Unpin>(
    r: &mut R,
) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut hdr = [0u8; 2];
    if r.read_exact(&mut hdr).await.is_err() {
        return Ok(None);
    }
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    if !masked {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unmasked client ws frame",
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
    if payload_len > MAX_WS_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "ws frame too large",
        ));
    }
    let mut mask = [0u8; 4];
    r.read_exact(&mut mask).await?;
    let mut payload = vec![0u8; payload_len];
    r.read_exact(&mut payload).await?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Ok(Some((opcode, payload)))
}

pub async fn run_pty_ws(
    mut stream: TcpStream,
    sec_ws_key: &str,
    pty_tx: mpsc::Sender<PtyCmd>,
    mut out_rx: broadcast::Receiver<Vec<u8>>,
    backlog: Vec<u8>,
) {
    let accept = accept_key(sec_ws_key);
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if stream.write_all(handshake.as_bytes()).await.is_err() {
        return;
    }
    let (mut reader, mut writer) = stream.into_split();
    if !backlog.is_empty() && write_frame(&mut writer, 0x2, &backlog).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            out = out_rx.recv() => {
                match out {
                    Ok(chunk) => {
                        if write_frame(&mut writer, 0x2, &chunk).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = write_frame(&mut writer, 0x8, &[]).await;
                        break;
                    }
                }
            }
            frame = read_client_frame(&mut reader) => {
                match frame {
                    Ok(Some((0x2, data))) => {
                        let sent = pty_tx.send(PtyCmd::Data(data)).await;
                        if sent.is_err() {
                            break;
                        }
                    }
                    Ok(Some((0x1, data))) => {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data) {
                            match v.get("type").and_then(|t| t.as_str()) {
                                Some("resize") => {
                                    let cols = v.get("cols").and_then(|n| n.as_u64()).unwrap_or(80) as u32;
                                    let rows = v.get("rows").and_then(|n| n.as_u64()).unwrap_or(24) as u32;
                                    let _ = pty_tx.send(PtyCmd::Resize(cols, rows)).await;
                                }
                                Some("input") => {
                                    if let Some(s) = v.get("data").and_then(|d| d.as_str()) {
                                        let _ = pty_tx.send(PtyCmd::Data(s.as_bytes().to_vec())).await;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Ok(Some((0x9, ping))) => {
                        let wrote = write_frame(&mut writer, 0xA, &ping).await;
                        if wrote.is_err() {
                            break;
                        }
                    }
                    Ok(Some((0x8, _))) | Ok(None) | Err(_) => break,
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_example_accept_key_matches_spec() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
