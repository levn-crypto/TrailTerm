//! Pure-Rust ZMODEM (`sz`/`rz`) codec and parser for JumpServer KoKo 443 WSS.
//! Zero extra dependencies, `#![forbid(unsafe_code)]`, strict CRC-16/CRC-32 verification
//! and filename sanitization to prevent path traversal or log-spoofed downloads.

use std::path::Path;

pub const ZPAD: u8 = b'*';
pub const ZDLE: u8 = 0x18;
pub const ZBIN: u8 = b'A';
pub const ZHEX: u8 = b'B';
pub const ZBIN32: u8 = b'C';

pub const ZRQINIT: u8 = 0;
pub const ZRINIT: u8 = 1;
pub const ZSINIT: u8 = 2;
pub const ZACK: u8 = 3;
pub const ZFILE: u8 = 4;
pub const ZSKIP: u8 = 5;
pub const ZABORT: u8 = 7;
pub const ZFIN: u8 = 8;
pub const ZRPOS: u8 = 9;
pub const ZDATA: u8 = 10;
pub const ZEOF: u8 = 11;
pub const ZFERR: u8 = 12;
pub const ZCAN: u8 = 16;

pub const ZCRCE: u8 = b'h'; // end of frame, header follows
pub const ZCRCG: u8 = b'i'; // frame continues non-stop
pub const ZCRCQ: u8 = b'j'; // frame continues, ZACK expected
pub const ZCRCW: u8 = b'k'; // end of frame, ZACK expected

pub const CANFDX: u8 = 0x01;
pub const CANOVIO: u8 = 0x02;
pub const CANFC32: u8 = 0x20;

/// 5x CAN + 5x BS: standard immediate ZMODEM abort sequence that exits `sz`/`rz` cleanly.
pub const ABORT_SEQ: &[u8] = &[
    0x18, 0x18, 0x18, 0x18, 0x18, 0x08, 0x08, 0x08, 0x08, 0x08,
];

/// Max safe download size (512 MiB) to protect local disk from runaway transfers.
pub const MAX_TRANSFER_BYTES: u64 = 512 * 1024 * 1024;

pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

pub fn zdle_encode_byte(b: u8, prev: u8, out: &mut Vec<u8>) {
    let need_escape = matches!(b, ZDLE | 0x10 | 0x90 | 0x11 | 0x91 | 0x13 | 0x93)
        || ((b == 0x0D || b == 0x8D) && (prev & 0x7F) == b'@');
    if need_escape {
        out.push(ZDLE);
        out.push(b ^ 0x40);
    } else {
        out.push(b);
    }
}

pub fn zdle_encode_slice(bytes: &[u8], out: &mut Vec<u8>) {
    let mut prev = 0u8;
    for &b in bytes {
        zdle_encode_byte(b, prev, out);
        prev = b;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZHeader {
    pub frame_type: u8,
    pub flags: [u8; 4],
    pub crc32_mode: bool,
}

impl ZHeader {
    pub fn pos(&self) -> u32 {
        u32::from_le_bytes(self.flags)
    }
}

pub fn encode_hex_header(frame_type: u8, flags: [u8; 4]) -> Vec<u8> {
    let raw = [frame_type, flags[0], flags[1], flags[2], flags[3]];
    let crc = crc16(&raw);
    let mut out = Vec::with_capacity(21);
    out.extend_from_slice(&[ZPAD, ZPAD, ZDLE, ZHEX]);
    for b in raw {
        out.extend_from_slice(format!("{b:02x}").as_bytes());
    }
    out.extend_from_slice(format!("{crc:04x}").as_bytes());
    out.push(b'\r');
    out.push(b'\n');
    if frame_type != ZFIN && frame_type != ZACK {
        out.push(0x11); // XON
    }
    out
}

pub fn encode_bin_header(frame_type: u8, flags: [u8; 4], use_crc32: bool) -> Vec<u8> {
    let raw = [frame_type, flags[0], flags[1], flags[2], flags[3]];
    let mut out = Vec::with_capacity(20);
    out.push(ZPAD);
    out.push(ZDLE);
    out.push(if use_crc32 { ZBIN32 } else { ZBIN });
    zdle_encode_slice(&raw, &mut out);
    if use_crc32 {
        let crc = crc32(&raw).to_le_bytes();
        zdle_encode_slice(&crc, &mut out);
    } else {
        let crc = crc16(&raw).to_be_bytes();
        zdle_encode_slice(&crc, &mut out);
    }
    out
}

pub fn encode_subpacket(payload: &[u8], frame_end: u8, use_crc32: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    zdle_encode_slice(payload, &mut out);
    out.push(ZDLE);
    out.push(frame_end);
    let mut crc_input = Vec::with_capacity(payload.len() + 1);
    crc_input.extend_from_slice(payload);
    crc_input.push(frame_end);
    if use_crc32 {
        let crc = crc32(&crc_input).to_le_bytes();
        zdle_encode_slice(&crc, &mut out);
    } else {
        let crc = crc16(&crc_input).to_be_bytes();
        zdle_encode_slice(&crc, &mut out);
    }
    out
}

/// Strictly sanitizes a remote ZMODEM filename to a safe Windows basename (no path traversal).
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .take(120)
        .collect();
    let cleaned = cleaned.trim_matches(['.', ' ']).to_string();
    let upper = cleaned.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    let reserved = matches!(
        stem,
        "" | "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved || cleaned.is_empty() {
        "download.bin".to_string()
    } else {
        let _ = Path::new(&cleaned);
        cleaned
    }
}

pub fn parse_zfile_info(subpacket: &[u8]) -> (String, u64) {
    let nul_pos = subpacket.iter().position(|&b| b == 0).unwrap_or(subpacket.len());
    let raw_name = String::from_utf8_lossy(&subpacket[..nul_pos]);
    let name = sanitize_filename(&raw_name);
    let size = if nul_pos + 1 < subpacket.len() {
        let rest = &subpacket[nul_pos + 1..];
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let meta = String::from_utf8_lossy(&rest[..end]);
        meta.split_whitespace()
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    } else {
        0
    };
    (name, size)
}

fn decode_hex_pair(hi: u8, lo: u8) -> Option<u8> {
    let h = match hi {
        b'0'..=b'9' => hi - b'0',
        b'a'..=b'f' => hi - b'a' + 10,
        b'A'..=b'F' => hi - b'A' + 10,
        _ => return None,
    };
    let l = match lo {
        b'0'..=b'9' => lo - b'0',
        b'a'..=b'f' => lo - b'a' + 10,
        b'A'..=b'F' => lo - b'A' + 10,
        _ => return None,
    };
    Some((h << 4) | l)
}

/// Decodes `count` ZDLE-escaped bytes starting at `buf[start]`.
/// Returns `Ok(Some((decoded, next_pos)))` or `Ok(None)` if more bytes are needed.
fn read_zdle_bytes(buf: &[u8], start: usize, count: usize) -> Result<Option<(Vec<u8>, usize)>, String> {
    let mut out = Vec::with_capacity(count);
    let mut i = start;
    while out.len() < count {
        if i >= buf.len() {
            return Ok(None);
        }
        let b = buf[i];
        i += 1;
        if b == ZDLE {
            if i >= buf.len() {
                return Ok(None);
            }
            let next = buf[i];
            i += 1;
            if next == ZDLE {
                // Multiple consecutive CANs indicate remote abort
                return Err("remote ZCAN abort".to_string());
            }
            let val = match next {
                b'l' => 0x7F,
                b'm' => 0xFF,
                other => other ^ 0x40,
            };
            out.push(val);
        } else if matches!(b, 0x11 | 0x13 | 0x91 | 0x93) {
            continue;
        } else {
            out.push(b);
        }
    }
    Ok(Some((out, i)))
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeaderParse {
    NeedMore,
    Aborted,
    Header(ZHeader, usize), // (header, bytes consumed from start of buf)
}

/// Scans `buf` for the next valid ZMODEM header (ZHEX, ZBIN, or ZBIN32) or 5x CAN abort.
pub fn parse_next_header(buf: &[u8]) -> HeaderParse {
    if buf.windows(5).any(|w| w == [ZDLE, ZDLE, ZDLE, ZDLE, ZDLE]) {
        return HeaderParse::Aborted;
    }
    let mut pos = 0;
    while pos < buf.len() {
        let Some(rel) = buf[pos..].iter().position(|&b| b == ZDLE) else {
            return HeaderParse::NeedMore;
        };
        let i = pos + rel;
        if i == 0 || buf[i - 1] != ZPAD {
            pos = i + 1;
            continue;
        }
        if i + 1 >= buf.len() {
            return HeaderParse::NeedMore;
        }
        match buf[i + 1] {
            ZHEX => {
                // ZDLE + 'B' + 14 hex chars (5 header bytes + 2 crc16 bytes)
                if i + 16 > buf.len() {
                    return HeaderParse::NeedMore;
                }
                let mut raw = [0u8; 7];
                let mut ok = true;
                for (k, slot) in raw.iter_mut().enumerate() {
                    if let Some(v) = decode_hex_pair(buf[i + 2 + k * 2], buf[i + 3 + k * 2]) {
                        *slot = v;
                    } else {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    pos = i + 1;
                    continue;
                }
                let expected_crc = u16::from_be_bytes([raw[5], raw[6]]);
                if crc16(&raw[..5]) != expected_crc {
                    pos = i + 1;
                    continue;
                }
                let mut end = i + 16;
                while end < buf.len() && matches!(buf[end], b'\r' | b'\n' | 0x8A | 0x11) {
                    end += 1;
                }
                return HeaderParse::Header(
                    ZHeader {
                        frame_type: raw[0],
                        flags: [raw[1], raw[2], raw[3], raw[4]],
                        crc32_mode: false,
                    },
                    end,
                );
            }
            ZBIN => match read_zdle_bytes(buf, i + 2, 7) {
                Ok(Some((raw, end))) => {
                    let expected_crc = u16::from_be_bytes([raw[5], raw[6]]);
                    if crc16(&raw[..5]) == expected_crc {
                        return HeaderParse::Header(
                            ZHeader {
                                frame_type: raw[0],
                                flags: [raw[1], raw[2], raw[3], raw[4]],
                                crc32_mode: false,
                            },
                            end,
                        );
                    }
                    pos = i + 1;
                }
                Ok(None) => return HeaderParse::NeedMore,
                Err(_) => return HeaderParse::Aborted,
            },
            ZBIN32 => match read_zdle_bytes(buf, i + 2, 9) {
                Ok(Some((raw, end))) => {
                    let expected_crc = u32::from_le_bytes([raw[5], raw[6], raw[7], raw[8]]);
                    if crc32(&raw[..5]) == expected_crc {
                        return HeaderParse::Header(
                            ZHeader {
                                frame_type: raw[0],
                                flags: [raw[1], raw[2], raw[3], raw[4]],
                                crc32_mode: true,
                            },
                            end,
                        );
                    }
                    pos = i + 1;
                }
                Ok(None) => return HeaderParse::NeedMore,
                Err(_) => return HeaderParse::Aborted,
            },
            _ => {
                pos = i + 1;
            }
        }
    }
    HeaderParse::NeedMore
}

#[derive(Debug, PartialEq, Eq)]
pub enum SubpacketParse {
    NeedMore,
    Aborted,
    CrcError(usize),
    Data {
        payload: Vec<u8>,
        frame_end: u8,
        consumed: usize,
    },
}

/// Parses one ZDLE-escaped ZMODEM data subpacket from the start of `buf`.
pub fn parse_subpacket(buf: &[u8], use_crc32: bool) -> SubpacketParse {
    let mut payload = Vec::new();
    let mut i = 0;
    let mut can_run = 0usize;
    while i < buf.len() {
        let b = buf[i];
        i += 1;
        if b == ZDLE {
            can_run += 1;
            if can_run >= 5 {
                return SubpacketParse::Aborted;
            }
            if i >= buf.len() {
                return SubpacketParse::NeedMore;
            }
            let next = buf[i];
            i += 1;
            if next == ZDLE {
                can_run += 1;
                if can_run >= 5 {
                    return SubpacketParse::Aborted;
                }
                continue;
            }
            can_run = 0;
            if matches!(next, ZCRCE | ZCRCG | ZCRCQ | ZCRCW) {
                let crc_len = if use_crc32 { 4 } else { 2 };
                match read_zdle_bytes(buf, i, crc_len) {
                    Ok(None) => return SubpacketParse::NeedMore,
                    Err(_) => return SubpacketParse::Aborted,
                    Ok(Some((crc_bytes, end))) => {
                        let mut crc_in = Vec::with_capacity(payload.len() + 1);
                        crc_in.extend_from_slice(&payload);
                        crc_in.push(next);
                        let valid = if use_crc32 {
                            crc32(&crc_in)
                                == u32::from_le_bytes([
                                    crc_bytes[0],
                                    crc_bytes[1],
                                    crc_bytes[2],
                                    crc_bytes[3],
                                ])
                        } else {
                            crc16(&crc_in) == u16::from_be_bytes([crc_bytes[0], crc_bytes[1]])
                        };
                        if valid {
                            return SubpacketParse::Data {
                                payload,
                                frame_end: next,
                                consumed: end,
                            };
                        }
                        return SubpacketParse::CrcError(end);
                    }
                }
            }
            let val = match next {
                b'l' => 0x7F,
                b'm' => 0xFF,
                other => other ^ 0x40,
            };
            payload.push(val);
        } else {
            can_run = 0;
            if matches!(b, 0x11 | 0x13 | 0x91 | 0x93) {
                continue;
            }
            payload.push(b);
        }
    }
    SubpacketParse::NeedMore
}

/// Fast zero-allocation check for a ZMODEM initiation signature (`**\x18B00` or `**\x18B01`).
pub fn find_zmodem_start(buf: &[u8]) -> Option<usize> {
    buf.windows(6)
        .position(|w| w[0] == ZPAD && w[1] == ZPAD && w[2] == ZDLE && w[3] == ZHEX && w[4] == b'0' && (w[5] == b'0' || w[5] == b'1'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zhex_zrinit_matches_lrzsz_vector() {
        let hdr = encode_hex_header(ZRINIT, [0, 0, 0, CANFDX | CANOVIO | CANFC32]);
        assert!(hdr.starts_with(b"**\x18B0100000023be50\r\n"));
        match parse_next_header(&hdr) {
            HeaderParse::Header(h, n) => {
                assert_eq!(h.frame_type, ZRINIT);
                assert_eq!(h.flags, [0, 0, 0, 0x23]);
                assert_eq!(n, hdr.len());
            }
            other => panic!("expected ZRINIT header, got {other:?}"),
        }
    }

    #[test]
    fn zbin32_header_and_subpacket_roundtrip() {
        let h_bytes = encode_bin_header(ZDATA, 1024u32.to_le_bytes(), true);
        let HeaderParse::Header(h, n) = parse_next_header(&h_bytes) else {
            panic!("failed to parse ZBIN32 header");
        };
        assert_eq!(n, h_bytes.len());
        assert_eq!(h.frame_type, ZDATA);
        assert_eq!(h.pos(), 1024);
        assert!(h.crc32_mode);

        let payload = b"hello\x18world\x11\x13@\r\n\x7f\xffbinary!";
        let sub = encode_subpacket(payload, ZCRCW, true);
        match parse_subpacket(&sub, true) {
            SubpacketParse::Data { payload: got, frame_end, consumed } => {
                assert_eq!(got, payload);
                assert_eq!(frame_end, ZCRCW);
                assert_eq!(consumed, sub.len());
            }
            other => panic!("expected Data, got {other:?}"),
        }
    }

    #[test]
    fn filename_sanitizer_blocks_traversal_and_reserved_names() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("C:\\Windows\\System32\\cmd.exe"), "cmd.exe");
        assert_eq!(sanitize_filename("CON.txt"), "download.bin");
        assert_eq!(sanitize_filename("app-2026.tar.gz"), "app-2026.tar.gz");
        let (name, sz) = parse_zfile_info(b"../logs/prod.log\x004096 1471234567 100644\x00");
        assert_eq!(name, "prod.log");
        assert_eq!(sz, 4096);
    }
}
