//! UTF-8 byte offset <-> UTF-16 editor offset / 1-based line-column mapping (`DEV-14-06`).

use crate::error::{DomainError, ErrorCode};

/// Detected line ending convention of a UTF-8 document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewlineKind {
    Lf,
    Crlf,
    Mixed,
    None,
}

/// Detects LF / CRLF / Mixed / None line endings in `text`.
pub fn detect_newline(text: &str) -> NewlineKind {
    let bytes = text.as_bytes();
    let mut has_lf = false;
    let mut has_crlf = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            has_crlf = true;
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            has_lf = true;
        }
        i += 1;
    }
    match (has_lf, has_crlf) {
        (false, false) => NewlineKind::None,
        (true, false) => NewlineKind::Lf,
        (false, true) => NewlineKind::Crlf,
        (true, true) => NewlineKind::Mixed,
    }
}

/// Resolved editor coordinates: 0-based UTF-16 code-unit offset + 1-based line/column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorPosition {
    pub utf16_offset: usize,
    pub line: usize,
    pub col_utf16: usize,
}

/// Maps a UTF-8 byte offset in `text` to UTF-16 editor offset and 1-based line/col.
pub fn byte_offset_to_editor_pos(
    text: &str,
    byte_offset: usize,
) -> Result<EditorPosition, DomainError> {
    if byte_offset > text.len() {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!(
                "byte offset {byte_offset} out of bounds for len {}",
                text.len()
            ),
        ));
    }
    if !text.is_char_boundary(byte_offset) {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!("byte offset {byte_offset} is not a valid UTF-8 char boundary"),
        ));
    }
    let mut utf16_offset = 0usize;
    let mut line = 1usize;
    let mut col_utf16 = 1usize;
    for ch in text[..byte_offset].chars() {
        let u16_len = ch.len_utf16();
        utf16_offset += u16_len;
        if ch == '\n' {
            line += 1;
            col_utf16 = 1;
        } else {
            col_utf16 += u16_len;
        }
    }
    Ok(EditorPosition {
        utf16_offset,
        line,
        col_utf16,
    })
}

/// Maps a half-open UTF-8 byte range `[start_byte, end_byte)` to UTF-16 code-unit offsets.
pub fn byte_range_to_utf16(
    text: &str,
    start_byte: usize,
    end_byte: usize,
) -> Result<(usize, usize), DomainError> {
    if start_byte > end_byte {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!("invalid byte range [{start_byte}, {end_byte})"),
        ));
    }
    let start = byte_offset_to_editor_pos(text, start_byte)?;
    let end = byte_offset_to_editor_pos(text, end_byte)?;
    Ok((start.utf16_offset, end.utf16_offset))
}

/// Maps a 0-based UTF-16 code-unit offset back to a UTF-8 byte offset.
/// Rejects offsets that exceed document length or split a UTF-16 surrogate pair.
pub fn utf16_offset_to_byte(text: &str, utf16_offset: usize) -> Result<usize, DomainError> {
    let mut cur_u16 = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if cur_u16 == utf16_offset {
            return Ok(byte_idx);
        }
        let next_u16 = cur_u16 + ch.len_utf16();
        if utf16_offset < next_u16 {
            return Err(DomainError::new(
                ErrorCode::InvalidArgument,
                format!("utf16 offset {utf16_offset} splits a surrogate pair"),
            ));
        }
        cur_u16 = next_u16;
    }
    if cur_u16 == utf16_offset {
        return Ok(text.len());
    }
    Err(DomainError::new(
        ErrorCode::InvalidArgument,
        format!("utf16 offset {utf16_offset} out of bounds (total {cur_u16})"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_cjk_emoji_crlf_and_rejects_bad_offsets() {
        // "# 中😀\r\ndef greeting():\r\n    return 1\r\n"
        // '#' (1B,1u16) ' ' (1B,1u16) '中' (3B,1u16) '😀' (4B,2u16) "\r\n" (2B,2u16) -> line 2 starts at byte 11, utf16 7
        let src = "# 中😀\r\ndef greeting():\r\n    return 1\r\n";
        assert_eq!(detect_newline(src), NewlineKind::Crlf);

        let pos = byte_offset_to_editor_pos(src, 11).unwrap();
        assert_eq!(pos.utf16_offset, 7);
        assert_eq!(pos.line, 2);
        assert_eq!(pos.col_utf16, 1);

        let (s_u16, e_u16) = byte_range_to_utf16(src, 15, 25).unwrap();
        assert_eq!(&src[15..25], "greeting()");
        assert_eq!((s_u16, e_u16), (11, 21));

        assert_eq!(utf16_offset_to_byte(src, 7).unwrap(), 11);
        assert_eq!(utf16_offset_to_byte(src, 3).unwrap(), 5); // right before 😀

        // Mid-UTF8-char inside '中' (bytes 2..5)
        assert_eq!(
            byte_offset_to_editor_pos(src, 3).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
        // Mid-surrogate-pair inside '😀' (utf16 3..5)
        assert_eq!(
            utf16_offset_to_byte(src, 4).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
        // Out-of-bounds
        assert_eq!(
            byte_offset_to_editor_pos(src, src.len() + 1)
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
    }
}
