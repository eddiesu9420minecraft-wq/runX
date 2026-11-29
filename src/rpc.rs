//! `Content-Length` framed JSON messages over a byte stream, as used by the
//! Language Server Protocol (`runxc lsp`) and the Debug Adapter Protocol (`runxc dap`).

use std::io::{self, BufRead, Write};

use serde_json::Value;

/// Read one message. `Ok(None)` at end of input.
pub fn read_message(r: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if length.is_some() {
                break;
            }
            continue; // stray blank line between messages
        }
        if let Some((k, v)) = l.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            length = Some(v.trim().parse().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("bad Content-Length `{v}`"),
                )
            })?);
        }
    }
    let n = length.unwrap_or(0);
    if n > 64 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid JSON: {e}")))
}

/// Write one message.
pub fn write_message(w: &mut impl Write, msg: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

/// Position conversions between runX columns (Unicode scalar values, 1-based)
/// and LSP / DAP UTF-16 columns (0-based for LSP).
pub mod pos {
    /// 0-based UTF-16 offset of the 1-based character column `col` in `line`.
    pub fn char_col_to_utf16(line: &str, col: u32) -> u32 {
        line.chars()
            .take(col.saturating_sub(1) as usize)
            .map(|c| c.len_utf16() as u32)
            .sum()
    }

    /// 1-based character column of the 0-based UTF-16 offset `u16col` in `line`.
    pub fn utf16_to_char_col(line: &str, u16col: u32) -> u32 {
        let mut units = 0u32;
        let mut col = 1u32;
        for c in line.chars() {
            if units >= u16col {
                break;
            }
            units += c.len_utf16() as u32;
            col += 1;
        }
        col
    }

    /// The text of 1-based line `line` (without the line break).
    pub fn line_text(text: &str, line: u32) -> &str {
        text.split('\n')
            .nth(line.saturating_sub(1) as usize)
            .map(|l| l.trim_end_matches('\r'))
            .unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut out = Vec::new();
        let v = serde_json::json!({"seq": 1, "command": "initialize", "text": "中文"});
        write_message(&mut out, &v).unwrap();
        write_message(&mut out, &serde_json::json!({"seq": 2})).unwrap();
        let mut r = io::BufReader::new(&out[..]);
        assert_eq!(read_message(&mut r).unwrap().unwrap(), v);
        assert_eq!(read_message(&mut r).unwrap().unwrap()["seq"], 2);
        assert!(read_message(&mut r).unwrap().is_none());
    }

    #[test]
    fn utf16_columns() {
        let line = "string s = \"😀a\"";
        // `a` is char column 14 (1-based); 😀 is 2 UTF-16 units.
        assert_eq!(pos::char_col_to_utf16(line, 14), 14);
        assert_eq!(pos::utf16_to_char_col(line, 14), 14);
        assert_eq!(pos::char_col_to_utf16("計算", 2), 1);
        assert_eq!(pos::utf16_to_char_col("計算", 1), 2);
    }
}
