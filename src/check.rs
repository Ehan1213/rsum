use crate::algo::Algorithm;
use crate::format::{needs_escaping, path_to_bytes, write_escaped_bytes};
use crate::hash::READ_BUFFER;
use crate::json::{JsonCheckRecord, JsonMode, JsonWriter};
use crate::progress::{ProgressGuard, ProgressTracker};
use crate::style::Theme;
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default)]
pub struct CheckOptions {
    pub ignore_missing: bool,
    pub quiet: bool,
    pub status: bool,
    pub strict: bool,
    pub warn: bool,
    pub stdout_theme: Theme,
    pub stderr_theme: Theme,
    pub json_mode: Option<JsonMode>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CheckEntry {
    pub algo: Algorithm,
    pub expected_hex: String,
    pub path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedLine {
    Skip,
    Valid(CheckEntry),
    Malformed,
}

enum CheckOutcome {
    Ok,
    Mismatch,
    IgnoredMissing,
    OpenOrReadError(io::Error),
}

#[cfg(unix)]
fn bytes_to_pathbuf(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

#[cfg(not(unix))]
fn bytes_to_pathbuf(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

fn is_valid_hex(bytes: &[u8], expected_len: usize) -> bool {
    bytes.len() == expected_len && bytes.iter().all(|b| b.is_ascii_hexdigit())
}

fn unescape_filename(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return None;
            }
            match bytes[i] {
                b'\\' => out.push(b'\\'),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                _ => return None,
            }
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    Some(out)
}

fn trim_leading_horizontal_ws(mut bytes: &[u8]) -> &[u8] {
    while let Some((&b, tail)) = bytes.split_first() {
        if b == b' ' || b == b'\t' {
            bytes = tail;
        } else {
            break;
        }
    }
    bytes
}

fn parse_tag_prefix(rest: &[u8], explicit_algo: Option<Algorithm>) -> Option<(Algorithm, &[u8])> {
    if let Some(forced) = explicit_algo {
        let after_algo = rest.strip_prefix(forced.tag_name().as_bytes())?;
        let after_lparen = after_algo
            .strip_prefix(b" ")
            .unwrap_or(after_algo)
            .strip_prefix(b"(")?;
        return Some((forced, after_lparen));
    }

    let tag_end = rest.iter().position(|&b| b == b' ' || b == b'(')?;
    let algo = Algorithm::from_tag(&rest[..tag_end])?;
    let after_algo = &rest[tag_end..];
    let after_lparen = after_algo
        .strip_prefix(b" ")
        .unwrap_or(after_algo)
        .strip_prefix(b"(")?;
    Some((algo, after_lparen))
}

fn parse_check_line(
    raw_line: &[u8],
    explicit_algo: Option<Algorithm>,
    bsd_reversed: &mut Option<bool>,
) -> ParsedLine {
    // Strip trailing \n and optional \r
    let mut line = raw_line;
    if line.ends_with(b"\n") {
        line = &line[..line.len() - 1];
    }
    if line.ends_with(b"\r") {
        line = &line[..line.len() - 1];
    }

    // Blank lines and column-0 '#' comments are skipped (before leading whitespace).
    if line.is_empty() || line.starts_with(b"#") {
        return ParsedLine::Skip;
    }

    let rest = trim_leading_horizontal_ws(line);

    let (escaped, rest) = if let Some(stripped) = rest.strip_prefix(b"\\") {
        (true, stripped)
    } else {
        (false, rest)
    };

    // 1. BSD / OpenSSL --tag format:
    //    "<ALGO_TAG> (<filename>) = <hex>" or "<ALGO_TAG>(<filename>)= <hex>"
    //    (optional single space before '(', optional spaces/tabs around '=')
    if let Some((tag_algo, after_lparen)) = parse_tag_prefix(rest, explicit_algo) {
        if let Some(rparen) = after_lparen.iter().rposition(|&b| b == b')')
            && let Some(after_eq) =
                trim_leading_horizontal_ws(&after_lparen[rparen + 1..]).strip_prefix(b"=")
        {
            let hex_bytes = trim_leading_horizontal_ws(after_eq);
            if is_valid_hex(hex_bytes, tag_algo.hex_len()) {
                let raw_name = &after_lparen[..rparen];
                let name_bytes = if escaped {
                    match unescape_filename(raw_name) {
                        Some(b) => b,
                        None => return ParsedLine::Malformed,
                    }
                } else {
                    raw_name.to_vec()
                };
                if let Some(path) = bytes_to_pathbuf(name_bytes) {
                    let expected_hex = std::str::from_utf8(hex_bytes)
                        .expect("ascii hex is utf8")
                        .to_string();
                    return ParsedLine::Valid(CheckEntry {
                        algo: tag_algo,
                        expected_hex,
                        path,
                    });
                }
            }
        }
        return ParsedLine::Malformed;
    }

    // 2. GNU standard / binary format or BSD reversed (single-space/tab) format:
    //    "<hex>  <filename>", "<hex> *<filename>", or "<hex> <filename>" (when bsd_reversed)
    let default_algo = explicit_algo.unwrap_or(Algorithm::Sha256);
    let hex_len = default_algo.hex_len();
    if rest.len() > hex_len + 1
        && is_valid_hex(&rest[..hex_len], hex_len)
        && matches!(rest[hex_len], b' ' | b'\t')
    {
        let after_sep = &rest[hex_len + 1..];
        let has_mode_char = after_sep.len() >= 2 && matches!(after_sep[0], b' ' | b'*');
        let (is_bsd_reversed, raw_name) = match *bsd_reversed {
            Some(true) => (true, after_sep),
            Some(false) => {
                if !has_mode_char {
                    return ParsedLine::Malformed;
                }
                (false, &after_sep[1..])
            }
            None => {
                if has_mode_char {
                    (false, &after_sep[1..])
                } else {
                    (true, after_sep)
                }
            }
        };
        let name_bytes = if escaped {
            match unescape_filename(raw_name) {
                Some(b) => b,
                None => return ParsedLine::Malformed,
            }
        } else {
            raw_name.to_vec()
        };
        if let Some(path) = bytes_to_pathbuf(name_bytes) {
            if bsd_reversed.is_none() {
                *bsd_reversed = Some(is_bsd_reversed);
            }
            let expected_hex = std::str::from_utf8(&rest[..hex_len])
                .expect("ascii hex is utf8")
                .to_string();
            return ParsedLine::Valid(CheckEntry {
                algo: default_algo,
                expected_hex,
                path,
            });
        }
    }

    ParsedLine::Malformed
}

#[derive(Clone, Copy)]
enum StatusStyle {
    Ok,
    Fail,
}

fn write_check_status_line<W: Write>(
    out: &mut W,
    path: &Path,
    status: &str,
    style: StatusStyle,
    theme: Theme,
) -> io::Result<()> {
    let raw = path_to_bytes(path);
    if needs_escaping(&raw) {
        out.write_all(b"\\")?;
        write_escaped_bytes(out, &raw)?;
    } else {
        out.write_all(&raw)?;
    }
    out.write_all(b": ")?;
    match style {
        StatusStyle::Ok => theme.write_green(out, status.as_bytes())?,
        StatusStyle::Fail => theme.write_red_bold(out, status.as_bytes())?,
    }
    out.write_all(b"\n")
}

fn verify_entries(
    entries: &[CheckEntry],
    ignore_missing: bool,
    tracker: Option<&ProgressTracker>,
) -> Vec<CheckOutcome> {
    let mut stdin_indices = Vec::new();
    let mut file_entries = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        if entry.path == Path::new("-") {
            stdin_indices.push((idx, entry));
        } else {
            file_entries.push((idx, entry));
        }
    }

    let (stdin_outcomes, file_outcomes) = rayon::join(
        || {
            if stdin_indices.is_empty() {
                return Vec::new();
            }
            let stdin = io::stdin();
            let mut lock = stdin.lock();
            stdin_indices
                .into_iter()
                .map(|(idx, entry)| {
                    let outcome = match entry.algo.hash_reader_with_progress(&mut lock, tracker) {
                        Ok(computed) if computed.eq_ignore_ascii_case(&entry.expected_hex) => {
                            if let Some(t) = tracker {
                                t.inc_files(1);
                            }
                            CheckOutcome::Ok
                        }
                        Ok(_) => {
                            if let Some(t) = tracker {
                                t.inc_files(1);
                                t.inc_errors(1);
                            }
                            CheckOutcome::Mismatch
                        }
                        Err(e) => {
                            if let Some(t) = tracker {
                                t.inc_errors(1);
                            }
                            CheckOutcome::OpenOrReadError(e)
                        }
                    };
                    (idx, outcome)
                })
                .collect::<Vec<_>>()
        },
        || {
            file_entries
                .into_par_iter()
                .map_init(
                    || vec![0u8; READ_BUFFER],
                    |buf, (idx, entry)| {
                        let outcome =
                            match entry
                                .algo
                                .hash_file_with_progress(&entry.path, buf, tracker)
                            {
                                Ok(computed)
                                    if computed.eq_ignore_ascii_case(&entry.expected_hex) =>
                                {
                                    if let Some(t) = tracker {
                                        t.inc_files(1);
                                    }
                                    CheckOutcome::Ok
                                }
                                Ok(_) => {
                                    if let Some(t) = tracker {
                                        t.inc_files(1);
                                        t.inc_errors(1);
                                    }
                                    CheckOutcome::Mismatch
                                }
                                Err(e) if ignore_missing && e.kind() == io::ErrorKind::NotFound => {
                                    CheckOutcome::IgnoredMissing
                                }
                                Err(e) => {
                                    if let Some(t) = tracker {
                                        t.inc_errors(1);
                                    }
                                    CheckOutcome::OpenOrReadError(e)
                                }
                            };
                        (idx, outcome)
                    },
                )
                .collect::<Vec<_>>()
        },
    );

    let mut slots: Vec<Option<CheckOutcome>> = (0..entries.len()).map(|_| None).collect();
    for (idx, outcome) in stdin_outcomes.into_iter().chain(file_outcomes) {
        slots[idx] = Some(outcome);
    }
    slots.into_iter().flatten().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutState {
    Ok,
    BrokenPipe,
    Error,
}

enum CheckWriter<W: Write> {
    Text(W),
    Json(JsonWriter<W>),
}

fn write_status_line<W: Write>(
    out: &mut W,
    out_state: &mut OutState,
    path: &Path,
    status: &str,
    style: StatusStyle,
    theme: Theme,
) {
    if *out_state != OutState::Ok {
        return;
    }
    if let Err(e) = write_check_status_line(out, path, status, style, theme) {
        if e.kind() == io::ErrorKind::BrokenPipe {
            *out_state = OutState::BrokenPipe;
        } else {
            eprintln!("rsum: stdout: {e}");
            *out_state = OutState::Error;
        }
    }
}

fn write_json_status<W: Write>(
    jw: &mut JsonWriter<W>,
    out_state: &mut OutState,
    rec: &JsonCheckRecord<'_>,
) {
    if *out_state != OutState::Ok {
        return;
    }
    if let Err(e) = jw.write_check_record(rec) {
        if e.kind() == io::ErrorKind::BrokenPipe {
            *out_state = OutState::BrokenPipe;
        } else {
            eprintln!("rsum: stdout: {e}");
            *out_state = OutState::Error;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_stream<R: Read, W: Write>(
    reader: R,
    source_label: &str,
    explicit_algo: Option<Algorithm>,
    opts: CheckOptions,
    out: &mut CheckWriter<W>,
    out_state: &mut OutState,
    bsd_reversed: &mut Option<bool>,
    tracker: Option<&ProgressTracker>,
    progress_guard: &mut Option<ProgressGuard>,
) -> bool {
    let mut buf_reader = BufReader::new(reader);
    let mut line_buf = Vec::new();
    let mut line_num: usize = 0;
    let mut entries = Vec::new();
    let mut malformed_count: usize = 0;
    let warn_algo_tag = explicit_algo.unwrap_or(Algorithm::Sha256).tag_name();

    loop {
        line_buf.clear();
        match buf_reader.read_until(b'\n', &mut line_buf) {
            Ok(0) => break,
            Ok(_) => {
                line_num += 1;
                match parse_check_line(&line_buf, explicit_algo, bsd_reversed) {
                    ParsedLine::Skip => {}
                    ParsedLine::Valid(entry) => entries.push(entry),
                    ParsedLine::Malformed => {
                        malformed_count += 1;
                        if opts.warn {
                            eprintln!(
                                "rsum: {source_label}: {line_num}: improperly formatted {warn_algo_tag} checksum line"
                            );
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("rsum: {source_label}: {e}");
                return false;
            }
        }
    }

    if entries.is_empty() {
        eprintln!("rsum: {source_label}: no properly formatted checksum lines found");
        return false;
    }

    let outcomes = verify_entries(&entries, opts.ignore_missing, tracker);

    if let Some(guard) = progress_guard.take() {
        guard.finish();
    }

    let mut matched_files: usize = 0;
    let mut mismatch_count: usize = 0;
    let mut read_error_count: usize = 0;

    for (entry, outcome) in entries.iter().zip(outcomes) {
        match outcome {
            CheckOutcome::Ok => {
                matched_files += 1;
                if !opts.quiet && !opts.status {
                    match out {
                        CheckWriter::Text(w) => write_status_line(
                            w,
                            out_state,
                            &entry.path,
                            "OK",
                            StatusStyle::Ok,
                            opts.stdout_theme,
                        ),
                        CheckWriter::Json(jw) => write_json_status(
                            jw,
                            out_state,
                            &JsonCheckRecord {
                                path: &entry.path,
                                algorithm: entry.algo.cli_name(),
                                status: "ok",
                                error: None,
                            },
                        ),
                    }
                }
            }
            CheckOutcome::Mismatch => {
                matched_files += 1;
                mismatch_count += 1;
                if !opts.status {
                    match out {
                        CheckWriter::Text(w) => write_status_line(
                            w,
                            out_state,
                            &entry.path,
                            "FAILED",
                            StatusStyle::Fail,
                            opts.stdout_theme,
                        ),
                        CheckWriter::Json(jw) => write_json_status(
                            jw,
                            out_state,
                            &JsonCheckRecord {
                                path: &entry.path,
                                algorithm: entry.algo.cli_name(),
                                status: "mismatch",
                                error: None,
                            },
                        ),
                    }
                }
            }
            CheckOutcome::IgnoredMissing => {}
            CheckOutcome::OpenOrReadError(err) => {
                matched_files += 1;
                read_error_count += 1;
                match out {
                    CheckWriter::Text(w) => {
                        eprintln!("rsum: {}: {err}", entry.path.display());
                        if !opts.status {
                            write_status_line(
                                w,
                                out_state,
                                &entry.path,
                                "FAILED open or read",
                                StatusStyle::Fail,
                                opts.stdout_theme,
                            );
                        }
                    }
                    CheckWriter::Json(jw) => {
                        if !opts.status {
                            let err_str = err.to_string();
                            write_json_status(
                                jw,
                                out_state,
                                &JsonCheckRecord {
                                    path: &entry.path,
                                    algorithm: entry.algo.cli_name(),
                                    status: "error",
                                    error: Some(&err_str),
                                },
                            );
                        }
                    }
                }
            }
        }
        if *out_state == OutState::BrokenPipe {
            break;
        }
    }

    if *out_state == OutState::BrokenPipe {
        return mismatch_count == 0
            && read_error_count == 0
            && !(opts.strict && malformed_count > 0);
    }

    if opts.ignore_missing && matched_files == 0 {
        if !opts.status {
            eprintln!("rsum: {source_label}: no file was verified");
        }
        return false;
    }

    if !opts.status {
        let warn_prefix = opts.stderr_theme.paint_yellow("WARNING:");
        if malformed_count > 0 {
            let noun = if malformed_count == 1 {
                "line is"
            } else {
                "lines are"
            };
            eprintln!("rsum: {warn_prefix} {malformed_count} {noun} improperly formatted");
        }
        if read_error_count > 0 {
            let noun = if read_error_count == 1 {
                "listed file"
            } else {
                "listed files"
            };
            eprintln!("rsum: {warn_prefix} {read_error_count} {noun} could not be read");
        }
        if mismatch_count > 0 {
            let noun = if mismatch_count == 1 {
                "computed checksum"
            } else {
                "computed checksums"
            };
            eprintln!("rsum: {warn_prefix} {mismatch_count} {noun} did NOT match");
        }
    }

    *out_state != OutState::Error
        && mismatch_count == 0
        && read_error_count == 0
        && !(opts.strict && malformed_count > 0)
}

pub fn run_check(
    paths: &[PathBuf],
    explicit_algo: Option<Algorithm>,
    opts: CheckOptions,
    tracker: Option<&ProgressTracker>,
    mut progress_guard: Option<ProgressGuard>,
) -> bool {
    let stdout = io::stdout();
    let buf_out = BufWriter::new(stdout.lock());
    let mut out = match opts.json_mode {
        Some(mode) => CheckWriter::Json(JsonWriter::new(buf_out, mode)),
        None => CheckWriter::Text(buf_out),
    };
    let mut out_state = OutState::Ok;
    let mut bsd_reversed = None;
    let mut all_ok = true;

    for path in paths {
        let ok = if path == Path::new("-") {
            let stdin = io::stdin();
            let lock = stdin.lock();
            check_stream(
                lock,
                "standard input",
                explicit_algo,
                opts,
                &mut out,
                &mut out_state,
                &mut bsd_reversed,
                tracker,
                &mut progress_guard,
            )
        } else {
            match File::open(path) {
                Ok(file) => {
                    let label = path.to_string_lossy();
                    check_stream(
                        file,
                        &label,
                        explicit_algo,
                        opts,
                        &mut out,
                        &mut out_state,
                        &mut bsd_reversed,
                        tracker,
                        &mut progress_guard,
                    )
                }
                Err(e) => {
                    if let Some(guard) = progress_guard.take() {
                        guard.finish();
                    }
                    eprintln!("rsum: {}: {e}", path.display());
                    false
                }
            }
        };
        all_ok &= ok;
        if out_state == OutState::BrokenPipe {
            break;
        }
    }

    if let Some(guard) = progress_guard.take() {
        guard.finish();
    }

    if out_state == OutState::Ok {
        let mut buf_out = match out {
            CheckWriter::Text(w) => w,
            CheckWriter::Json(jw) => {
                if opts.status {
                    return all_ok;
                }
                match jw.finish() {
                    Ok(w) => w,
                    Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return all_ok,
                    Err(e) => {
                        eprintln!("rsum: stdout: {e}");
                        return false;
                    }
                }
            }
        };
        if let Err(e) = buf_out.flush()
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            eprintln!("rsum: stdout: {e}");
            return false;
        }
    }

    all_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn parse_line(raw: &[u8]) -> ParsedLine {
        let mut bsd_reversed = None;
        parse_check_line(raw, None, &mut bsd_reversed)
    }

    #[test]
    fn parses_standard_binary_tag_and_escaped_lines() {
        assert_eq!(
            parse_line(format!("{ABC}  foo.txt\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from("foo.txt"),
            })
        );
        assert_eq!(
            parse_line(format!("{ABC} *bar.bin\r\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from("bar.bin"),
            })
        );
        assert_eq!(
            parse_line(format!("SHA256 (a (1).txt) = {ABC}\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from("a (1).txt"),
            })
        );
        assert_eq!(
            parse_line(format!("\\{ABC}  a\\\\b\\nc\\rd\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from("a\\b\nc\rd"),
            })
        );
        assert_eq!(
            parse_line(format!("\\SHA256 (a\\nb.txt) = {ABC}\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from("a\nb.txt"),
            })
        );
    }

    #[test]
    fn handles_comments_blanks_and_malformed_lines() {
        assert_eq!(parse_line(b"\n"), ParsedLine::Skip);
        assert_eq!(parse_line(b"\r\n"), ParsedLine::Skip);
        assert_eq!(parse_line(b"# comment\n"), ParsedLine::Skip);
        assert_eq!(parse_line(b"   \n"), ParsedLine::Malformed);
        assert_eq!(parse_line(b"\t\n"), ParsedLine::Malformed);
        assert_eq!(parse_line(b"  # indented comment\n"), ParsedLine::Malformed);
        assert_eq!(parse_line(b"\t# tabbed comment\n"), ParsedLine::Malformed);
        assert_eq!(parse_line(b"not a valid line\n"), ParsedLine::Malformed);
        // Invalid escape sequence
        assert_eq!(
            parse_line(format!("\\{ABC}  bad\\escape\n").as_bytes()),
            ParsedLine::Malformed
        );
        // Backslash before space is malformed
        assert_eq!(
            parse_line(format!("\\ {ABC}  foo.txt\n").as_bytes()),
            ParsedLine::Malformed
        );
        // More than one space or a tab between ALGO_TAG and '(' is malformed
        assert_eq!(
            parse_line(format!("SHA256  (foo.txt) = {ABC}\n").as_bytes()),
            ParsedLine::Malformed
        );
        assert_eq!(
            parse_line(format!("SHA256\t(foo.txt) = {ABC}\n").as_bytes()),
            ParsedLine::Malformed
        );
        // Trailing space after BSD hash is malformed
        assert_eq!(
            parse_line(format!("SHA256 (foo.txt) = {ABC} \n").as_bytes()),
            ParsedLine::Malformed
        );
    }

    #[test]
    fn parses_openssl_tags_leading_whitespace_and_flexible_separators() {
        let expected = ParsedLine::Valid(CheckEntry {
            algo: Algorithm::Sha256,
            expected_hex: ABC.into(),
            path: PathBuf::from("a.txt"),
        });

        for line in [
            format!("SHA256(a.txt)= {ABC}\n"),
            format!("SHA256(a.txt) = {ABC}\n"),
            format!("SHA256 (a.txt)= {ABC}\n"),
            format!("SHA256 (a.txt) = {ABC}\n"),
            format!("SHA256(a.txt)={ABC}\n"),
            format!("SHA256 (a.txt)\t=\t{ABC}\n"),
            format!("SHA256 (a.txt)  =  {ABC}\n"),
            format!(" {ABC}  a.txt\n"),
            format!("\t{ABC}  a.txt\n"),
            format!(" \t {ABC}  a.txt\n"),
            format!(" SHA256(a.txt)= {ABC}\n"),
            format!("\tSHA256 (a.txt) = {ABC}\n"),
            format!(" \\{ABC}  a.txt\n"),
            format!("\t\\SHA256(a.txt)= {ABC}\n"),
            format!("{ABC} a.txt\n"),
            format!("{ABC}\ta.txt\n"),
            format!("{ABC}\t a.txt\n"),
            format!("{ABC}\t*a.txt\n"),
        ] {
            assert_eq!(parse_line(line.as_bytes()), expected, "failed on {line:?}");
        }

        // Edge-case filenames preserved verbatim
        assert_eq!(
            parse_line(format!("{ABC}   a.txt\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from(" a.txt"),
            })
        );
        assert_eq!(
            parse_line(format!("{ABC}  \n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from(" "),
            })
        );
        assert_eq!(
            parse_line(format!("{ABC} *\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from("*"),
            })
        );
        assert_eq!(
            parse_line(format!("SHA256 (a) = b.txt) = {ABC}\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Sha256,
                expected_hex: ABC.into(),
                path: PathBuf::from("a) = b.txt"),
            })
        );

        // Once two-char GNU separator is seen, single-space separator is rejected
        let mut bsd_reversed = None;
        assert_eq!(
            parse_check_line(
                format!("{ABC}  a.txt\n").as_bytes(),
                None,
                &mut bsd_reversed
            ),
            expected
        );
        assert_eq!(bsd_reversed, Some(false));
        assert_eq!(
            parse_check_line(format!("{ABC} a.txt\n").as_bytes(), None, &mut bsd_reversed),
            ParsedLine::Malformed
        );
    }

    #[test]
    fn parses_multi_algo_tags_and_respects_explicit_algo() {
        let b3 = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";
        let x3 = "78af5f94892f3950";

        // Auto-detect BLAKE3 and XXH3 tags when explicit_algo is None
        assert_eq!(
            parse_line(format!("BLAKE3 (a.txt) = {b3}\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Blake3,
                expected_hex: b3.into(),
                path: PathBuf::from("a.txt"),
            })
        );
        assert_eq!(
            parse_line(format!("XXH3 (a.txt) = {x3}\n").as_bytes()),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Xxh3,
                expected_hex: x3.into(),
                path: PathBuf::from("a.txt"),
            })
        );
        // Unknown tag is rejected
        assert_eq!(
            parse_line(b"MD5 (a.txt) = 900150983cd24fb0d6963f7d28e17f72\n"),
            ParsedLine::Malformed
        );
        // Wrong hex length for tag is rejected
        assert_eq!(
            parse_line(format!("XXH3 (a.txt) = {ABC}\n").as_bytes()),
            ParsedLine::Malformed
        );

        // Forced explicit_algo rejects non-matching tags
        let mut bsd_reversed = None;
        assert_eq!(
            parse_check_line(
                format!("BLAKE3 (a.txt) = {b3}\n").as_bytes(),
                Some(Algorithm::Sha256),
                &mut bsd_reversed,
            ),
            ParsedLine::Malformed
        );
        assert_eq!(
            parse_check_line(
                format!("BLAKE3 (a.txt) = {b3}\n").as_bytes(),
                Some(Algorithm::Blake3),
                &mut bsd_reversed,
            ),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Blake3,
                expected_hex: b3.into(),
                path: PathBuf::from("a.txt"),
            })
        );
        assert_eq!(
            parse_check_line(
                format!("{x3}  a.txt\n").as_bytes(),
                Some(Algorithm::Xxh3),
                &mut bsd_reversed,
            ),
            ParsedLine::Valid(CheckEntry {
                algo: Algorithm::Xxh3,
                expected_hex: x3.into(),
                path: PathBuf::from("a.txt"),
            })
        );
    }

    #[test]
    fn write_status_line_distinguishes_broken_pipe_from_other_errors() {
        struct FailWriter(io::ErrorKind);
        impl Write for FailWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(self.0, "simulated error"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::new(self.0, "simulated error"))
            }
        }

        let mut bp = FailWriter(io::ErrorKind::BrokenPipe);
        let mut state = OutState::Ok;
        write_status_line(
            &mut bp,
            &mut state,
            Path::new("a.txt"),
            "OK",
            StatusStyle::Ok,
            Theme::plain(),
        );
        assert_eq!(state, OutState::BrokenPipe);

        let mut other = FailWriter(io::ErrorKind::PermissionDenied);
        let mut state = OutState::Ok;
        write_status_line(
            &mut other,
            &mut state,
            Path::new("a.txt"),
            "OK",
            StatusStyle::Ok,
            Theme::plain(),
        );
        assert_eq!(state, OutState::Error);
    }
}
