//! Standalone, zero-dependency RFC 8259 JSON and JSON Lines serializer.
//!
//! # Schemas
//!
//! - **Hash record** ([`JsonHashRecord`]):
//!   - Success: `{"path":"...","algorithm":"sha256","hash":"..."}`
//!   - Error: `{"path":"...","algorithm":"sha256","hash":null,"error":"..."}`
//!   - The `"hash"` field is always present (`"..."` or `null`); `"error"` is
//!     omitted when `None`.
//! - **Check record** ([`JsonCheckRecord`]):
//!   - Without error: `{"path":"...","algorithm":"sha256","status":"ok"}`
//!   - With error: `{"path":"...","algorithm":"sha256","status":"error","error":"..."}`
//!   - Valid `status` values are `"ok"`, `"mismatch"`, `"error"`, and `"missing"`.
//!   - `"error"` is omitted when `None`.
//! - **Tree record** ([`JsonTreeRecord`]):
//!   - `{"root":"...","algorithm":"sha256","hash":"...","files":42}`
//!
//! Non-UTF-8 paths are formatted lossily via [`Path::to_string_lossy`].

use std::io::{self, Write};
use std::path::Path;

/// Output framing mode for streaming JSON records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonMode {
    /// Emit a pretty-framed JSON array (`[\n  {...},\n  {...}\n]\n`, or `[]\n` when empty).
    Array,
    /// Emit one compact JSON object per line (`{...}\n`, or empty output when no records).
    Lines,
}

/// A single file hashing result to serialize as JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JsonHashRecord<'a> {
    pub path: &'a Path,
    pub algorithm: &'a str,
    pub hash: Option<&'a str>,
    pub error: Option<&'a str>,
}

/// A single checksum verification result to serialize as JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JsonCheckRecord<'a> {
    pub path: &'a Path,
    pub algorithm: &'a str,
    pub status: &'a str,
    pub error: Option<&'a str>,
}

/// A directory tree hash summary to serialize as JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JsonTreeRecord<'a> {
    pub root: &'a Path,
    pub algorithm: &'a str,
    pub hash: &'a str,
    pub files: usize,
}

/// Writes `s` as an RFC 8259 JSON string literal (including surrounding quotes).
///
/// Escapes `"`, `\`, `\b` (`0x08`), `\f` (`0x0c`), `\n` (`0x0a`), `\r` (`0x0d`),
/// `\t` (`0x09`), and all remaining control characters `< 0x20` as `\u00XX`.
/// Valid UTF-8 sequences outside those characters are written untouched.
pub fn write_json_string<W: Write>(out: &mut W, s: &str) -> io::Result<()> {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    out.write_all(b"\"")?;
    let bytes = s.as_bytes();
    let mut start = 0;

    for (i, &b) in bytes.iter().enumerate() {
        let escaped: &[u8] = match b {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x08 => b"\\b",
            0x0c => b"\\f",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x00..=0x1f => {
                if start < i {
                    out.write_all(&bytes[start..i])?;
                }
                let buf = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[(b >> 4) as usize],
                    HEX[(b & 0x0f) as usize],
                ];
                out.write_all(&buf)?;
                start = i + 1;
                continue;
            }
            _ => continue,
        };

        if start < i {
            out.write_all(&bytes[start..i])?;
        }
        out.write_all(escaped)?;
        start = i + 1;
    }

    if start < bytes.len() {
        out.write_all(&bytes[start..])?;
    }
    out.write_all(b"\"")
}

/// Streaming writer for JSON array (`--json`) and JSON Lines (`--jsonl`) records.
#[derive(Debug)]
pub struct JsonWriter<W: Write> {
    out: W,
    mode: JsonMode,
    count: usize,
}

impl<W: Write> JsonWriter<W> {
    /// Creates a new streaming JSON writer over `out` in the given [`JsonMode`].
    pub fn new(out: W, mode: JsonMode) -> Self {
        Self {
            out,
            mode,
            count: 0,
        }
    }

    /// Writes pre-formatted raw bytes (used for batched `JsonMode::Lines` output).
    pub fn write_raw_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)
    }

    /// Writes a [`JsonHashRecord`] to the stream.
    pub fn write_hash_record(&mut self, rec: &JsonHashRecord<'_>) -> io::Result<()> {
        self.write_record(|out| {
            let path = rec.path.to_string_lossy();
            out.write_all(b"{\"path\":")?;
            write_json_string(out, &path)?;
            out.write_all(b",\"algorithm\":")?;
            write_json_string(out, rec.algorithm)?;
            out.write_all(b",\"hash\":")?;
            match rec.hash {
                Some(h) => write_json_string(out, h)?,
                None => out.write_all(b"null")?,
            }
            if let Some(err) = rec.error {
                out.write_all(b",\"error\":")?;
                write_json_string(out, err)?;
            }
            out.write_all(b"}")
        })
    }

    /// Writes a [`JsonCheckRecord`] to the stream.
    pub fn write_check_record(&mut self, rec: &JsonCheckRecord<'_>) -> io::Result<()> {
        self.write_record(|out| {
            let path = rec.path.to_string_lossy();
            out.write_all(b"{\"path\":")?;
            write_json_string(out, &path)?;
            out.write_all(b",\"algorithm\":")?;
            write_json_string(out, rec.algorithm)?;
            out.write_all(b",\"status\":")?;
            write_json_string(out, rec.status)?;
            if let Some(err) = rec.error {
                out.write_all(b",\"error\":")?;
                write_json_string(out, err)?;
            }
            out.write_all(b"}")
        })
    }

    /// Writes a [`JsonTreeRecord`] to the stream.
    pub fn write_tree_record(&mut self, rec: &JsonTreeRecord<'_>) -> io::Result<()> {
        self.write_record(|out| write_tree_object(out, rec))
    }

    /// Flushes the underlying writer.
    #[allow(dead_code)]
    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    /// Finalizes the JSON stream and returns the inner writer.
    ///
    /// In [`JsonMode::Array`] mode, emits `[]\n` if no records were written, or
    /// `\n]\n` to close the array. In [`JsonMode::Lines`] mode, emits nothing
    /// extra.
    pub fn finish(mut self) -> io::Result<W> {
        if self.mode == JsonMode::Array {
            if self.count == 0 {
                self.out.write_all(b"[]\n")?;
            } else {
                self.out.write_all(b"\n]\n")?;
            }
        }
        Ok(self.out)
    }

    fn write_record<F>(&mut self, write_obj: F) -> io::Result<()>
    where
        F: FnOnce(&mut W) -> io::Result<()>,
    {
        match self.mode {
            JsonMode::Array => {
                if self.count == 0 {
                    self.out.write_all(b"[\n  ")?;
                } else {
                    self.out.write_all(b",\n  ")?;
                }
                write_obj(&mut self.out)?;
            }
            JsonMode::Lines => {
                write_obj(&mut self.out)?;
                self.out.write_all(b"\n")?;
            }
        }
        self.count += 1;
        Ok(())
    }
}

fn write_tree_object<W: Write>(out: &mut W, rec: &JsonTreeRecord<'_>) -> io::Result<()> {
    let root = rec.root.to_string_lossy();
    out.write_all(b"{\"root\":")?;
    write_json_string(out, &root)?;
    out.write_all(b",\"algorithm\":")?;
    write_json_string(out, rec.algorithm)?;
    out.write_all(b",\"hash\":")?;
    write_json_string(out, rec.hash)?;
    write!(out, ",\"files\":{}}}", rec.files)
}

/// Writes a single [`JsonTreeRecord`] as a compact JSON object followed by `\n`.
#[allow(dead_code)]
pub fn write_tree_json<W: Write>(out: &mut W, rec: &JsonTreeRecord<'_>) -> io::Result<()> {
    write_tree_object(out, rec)?;
    out.write_all(b"\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn escape_to_string(s: &str) -> String {
        let mut buf = Vec::new();
        write_json_string(&mut buf, s).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn escapes_rfc8259_special_and_control_chars() {
        assert_eq!(escape_to_string(""), r#""""#);
        assert_eq!(escape_to_string("plain text 123"), r#""plain text 123""#);
        assert_eq!(escape_to_string(r#"quote"here"#), r#""quote\"here""#);
        assert_eq!(escape_to_string(r"back\slash"), r#""back\\slash""#);
        assert_eq!(escape_to_string("\x08"), r#""\b""#);
        assert_eq!(escape_to_string("\x0c"), r#""\f""#);
        assert_eq!(escape_to_string("\n"), r#""\n""#);
        assert_eq!(escape_to_string("\r"), r#""\r""#);
        assert_eq!(escape_to_string("\t"), r#""\t""#);
        assert_eq!(escape_to_string("\x00"), r#""\u0000""#);
        assert_eq!(escape_to_string("\x01\x0b\x1f"), r#""\u0001\u000b\u001f""#);
        assert_eq!(
            escape_to_string("a\"b\\c\x08d\x0ce\nf\rg\th\x00i\x1fj"),
            r#""a\"b\\c\bd\fe\nf\rg\th\u0000i\u001fj""#
        );
    }

    #[test]
    fn preserves_utf8_and_non_control_ascii() {
        assert_eq!(
            escape_to_string("café résumé 🚀 日本語 / ~ \x7f"),
            "\"café résumé 🚀 日本語 / ~ \x7f\""
        );
    }

    #[test]
    fn escapes_all_control_characters_below_0x20() {
        for byte in 0u8..0x20 {
            let s = String::from(byte as char);
            let actual = escape_to_string(&s);
            let expected = match byte {
                0x08 => r#""\b""#.to_string(),
                0x09 => r#""\t""#.to_string(),
                0x0a => r#""\n""#.to_string(),
                0x0c => r#""\f""#.to_string(),
                0x0d => r#""\r""#.to_string(),
                _ => format!(r#""\u00{byte:02x}""#),
            };
            assert_eq!(actual, expected, "mismatch for byte 0x{byte:02x}");
        }
    }

    #[test]
    fn array_mode_empty_single_and_multiple() {
        // Empty array
        let writer = JsonWriter::new(Vec::new(), JsonMode::Array);
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(out, "[]\n");

        // Single item
        let mut writer = JsonWriter::new(Vec::new(), JsonMode::Array);
        writer
            .write_hash_record(&JsonHashRecord {
                path: Path::new("foo.txt"),
                algorithm: "sha256",
                hash: Some("abcd"),
                error: None,
            })
            .unwrap();
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(
            out,
            "[\n  {\"path\":\"foo.txt\",\"algorithm\":\"sha256\",\"hash\":\"abcd\"}\n]\n"
        );

        // Multiple items (success + error)
        let mut writer = JsonWriter::new(Vec::new(), JsonMode::Array);
        writer
            .write_hash_record(&JsonHashRecord {
                path: Path::new("a.txt"),
                algorithm: "sha256",
                hash: Some("1111"),
                error: None,
            })
            .unwrap();
        writer
            .write_hash_record(&JsonHashRecord {
                path: Path::new("b\"\\c\n.txt"),
                algorithm: "sha256",
                hash: None,
                error: Some("permission denied"),
            })
            .unwrap();
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(
            out,
            concat!(
                "[\n",
                "  {\"path\":\"a.txt\",\"algorithm\":\"sha256\",\"hash\":\"1111\"},\n",
                "  {\"path\":\"b\\\"\\\\c\\n.txt\",\"algorithm\":\"sha256\",\"hash\":null,\"error\":\"permission denied\"}\n",
                "]\n",
            )
        );
    }

    #[test]
    fn lines_mode_empty_and_streaming() {
        let writer = JsonWriter::new(Vec::new(), JsonMode::Lines);
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(out, "");

        let mut writer = JsonWriter::new(Vec::new(), JsonMode::Lines);
        writer
            .write_hash_record(&JsonHashRecord {
                path: Path::new("one.bin"),
                algorithm: "blake3",
                hash: Some("deadbeef"),
                error: None,
            })
            .unwrap();
        writer
            .write_hash_record(&JsonHashRecord {
                path: Path::new("two.bin"),
                algorithm: "blake3",
                hash: None,
                error: Some("not found"),
            })
            .unwrap();
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(
            out,
            concat!(
                "{\"path\":\"one.bin\",\"algorithm\":\"blake3\",\"hash\":\"deadbeef\"}\n",
                "{\"path\":\"two.bin\",\"algorithm\":\"blake3\",\"hash\":null,\"error\":\"not found\"}\n",
            )
        );
    }

    #[test]
    fn check_records_in_array_and_lines_modes() {
        let mut writer = JsonWriter::new(Vec::new(), JsonMode::Lines);
        writer
            .write_check_record(&JsonCheckRecord {
                path: Path::new("ok.txt"),
                algorithm: "sha256",
                status: "ok",
                error: None,
            })
            .unwrap();
        writer
            .write_check_record(&JsonCheckRecord {
                path: Path::new("bad.txt"),
                algorithm: "sha256",
                status: "mismatch",
                error: None,
            })
            .unwrap();
        writer
            .write_check_record(&JsonCheckRecord {
                path: Path::new("gone.txt"),
                algorithm: "sha256",
                status: "missing",
                error: Some("No such file or directory"),
            })
            .unwrap();
        writer
            .write_check_record(&JsonCheckRecord {
                path: Path::new("err.txt"),
                algorithm: "sha256",
                status: "error",
                error: Some("Permission denied"),
            })
            .unwrap();
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(
            out,
            concat!(
                "{\"path\":\"ok.txt\",\"algorithm\":\"sha256\",\"status\":\"ok\"}\n",
                "{\"path\":\"bad.txt\",\"algorithm\":\"sha256\",\"status\":\"mismatch\"}\n",
                "{\"path\":\"gone.txt\",\"algorithm\":\"sha256\",\"status\":\"missing\",\"error\":\"No such file or directory\"}\n",
                "{\"path\":\"err.txt\",\"algorithm\":\"sha256\",\"status\":\"error\",\"error\":\"Permission denied\"}\n",
            )
        );

        let mut writer = JsonWriter::new(Vec::new(), JsonMode::Array);
        writer
            .write_check_record(&JsonCheckRecord {
                path: Path::new("ok.txt"),
                algorithm: "sha256",
                status: "ok",
                error: None,
            })
            .unwrap();
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(
            out,
            "[\n  {\"path\":\"ok.txt\",\"algorithm\":\"sha256\",\"status\":\"ok\"}\n]\n"
        );
    }

    #[test]
    fn writes_tree_json() {
        let mut buf = Vec::new();
        write_tree_json(
            &mut buf,
            &JsonTreeRecord {
                root: Path::new("src/dir \"quoted\""),
                algorithm: "sha256",
                hash: "0123456789abcdef",
                files: 42,
            },
        )
        .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert_eq!(
            out,
            "{\"root\":\"src/dir \\\"quoted\\\"\",\"algorithm\":\"sha256\",\"hash\":\"0123456789abcdef\",\"files\":42}\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn handles_non_utf8_paths_lossily() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let raw = Path::new(OsStr::from_bytes(b"dir/bad\xffname.txt"));
        let mut writer = JsonWriter::new(Vec::new(), JsonMode::Lines);
        writer
            .write_hash_record(&JsonHashRecord {
                path: raw,
                algorithm: "sha256",
                hash: Some("cafe"),
                error: None,
            })
            .unwrap();
        let out = String::from_utf8(writer.finish().unwrap()).unwrap();
        assert_eq!(
            out,
            "{\"path\":\"dir/bad\u{fffd}name.txt\",\"algorithm\":\"sha256\",\"hash\":\"cafe\"}\n"
        );
    }
}
