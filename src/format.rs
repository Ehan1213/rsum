use crate::style::Theme;
use std::borrow::Cow;
use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputOptions {
    pub binary: bool,
    pub tag: bool,
    pub zero: bool,
    pub theme: Theme,
}

#[cfg(unix)]
pub fn path_to_bytes(path: &Path) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(path.as_os_str().as_bytes())
}

#[cfg(not(unix))]
pub fn path_to_bytes(path: &Path) -> Cow<'_, [u8]> {
    match path.to_string_lossy() {
        Cow::Borrowed(s) => Cow::Borrowed(s.as_bytes()),
        Cow::Owned(s) => Cow::Owned(s.into_bytes()),
    }
}

pub fn needs_escaping(bytes: &[u8]) -> bool {
    bytes.iter().any(|&b| matches!(b, b'\\' | b'\n' | b'\r'))
}

pub fn write_escaped_bytes<W: Write>(out: &mut W, bytes: &[u8]) -> io::Result<()> {
    for &b in bytes {
        match b {
            b'\\' => out.write_all(b"\\\\")?,
            b'\n' => out.write_all(b"\\n")?,
            b'\r' => out.write_all(b"\\r")?,
            _ => out.write_all(&[b])?,
        }
    }
    Ok(())
}

pub fn write_digest_line<W: Write>(
    out: &mut W,
    algo_tag: &str,
    hash: &str,
    path: &Path,
    opts: OutputOptions,
) -> io::Result<()> {
    let raw = path_to_bytes(path);
    let escaped = !opts.zero && needs_escaping(&raw);
    let theme = if opts.zero {
        Theme::plain()
    } else {
        opts.theme
    };

    if escaped {
        out.write_all(b"\\")?;
    }

    if opts.tag {
        out.write_all(algo_tag.as_bytes())?;
        out.write_all(b" (")?;
        if escaped {
            write_escaped_bytes(out, &raw)?;
        } else {
            out.write_all(&raw)?;
        }
        out.write_all(b") = ")?;
        theme.write_dim(out, hash.as_bytes())?;
    } else {
        theme.write_dim(out, hash.as_bytes())?;
        if opts.binary {
            out.write_all(b" *")?;
        } else {
            out.write_all(b"  ")?;
        }
        if escaped {
            write_escaped_bytes(out, &raw)?;
        } else {
            out.write_all(&raw)?;
        }
    }

    if opts.zero {
        out.write_all(b"\0")?;
    } else {
        out.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(path: &Path, opts: OutputOptions) -> Vec<u8> {
        let mut buf = Vec::new();
        write_digest_line(&mut buf, "SHA256", "deadbeef", path, opts).unwrap();
        buf
    }

    #[test]
    fn formats_standard_and_binary_and_tag() {
        let p = Path::new("foo.txt");
        assert_eq!(
            render(
                p,
                OutputOptions {
                    binary: false,
                    tag: false,
                    zero: false,
                    theme: Theme::plain(),
                }
            ),
            b"deadbeef  foo.txt\n"
        );
        assert_eq!(
            render(
                p,
                OutputOptions {
                    binary: true,
                    tag: false,
                    zero: false,
                    theme: Theme::plain(),
                }
            ),
            b"deadbeef *foo.txt\n"
        );
        assert_eq!(
            render(
                p,
                OutputOptions {
                    binary: false,
                    tag: true,
                    zero: false,
                    theme: Theme::plain(),
                }
            ),
            b"SHA256 (foo.txt) = deadbeef\n"
        );
    }

    #[test]
    fn escapes_special_chars_unless_zero() {
        let p = Path::new("a\\b\nc\rd");
        assert_eq!(
            render(
                p,
                OutputOptions {
                    binary: false,
                    tag: false,
                    zero: false,
                    theme: Theme::plain(),
                }
            ),
            b"\\deadbeef  a\\\\b\\nc\\rd\n"
        );
        assert_eq!(
            render(
                p,
                OutputOptions {
                    binary: false,
                    tag: true,
                    zero: false,
                    theme: Theme::plain(),
                }
            ),
            b"\\SHA256 (a\\\\b\\nc\\rd) = deadbeef\n"
        );
        assert_eq!(
            render(
                p,
                OutputOptions {
                    binary: false,
                    tag: false,
                    zero: true,
                    theme: Theme::plain(),
                }
            ),
            b"deadbeef  a\\b\nc\rd\0"
        );
    }
}
