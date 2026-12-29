use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const RSUM: &str = env!("CARGO_BIN_EXE_rsum");

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rsum_parity_{}_{}_{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_bin<I, S>(bin: &str, args: I, cwd: &Path, stdin_data: Option<&[u8]>) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd.spawn().expect("spawn binary");
    if let Some(data) = stdin_data {
        child
            .stdin
            .as_mut()
            .expect("stdin pipe")
            .write_all(data)
            .expect("write stdin");
    }
    child.wait_with_output().expect("wait for output")
}

fn assert_parity<I, S>(args: I, cwd: &Path, stdin_data: Option<&[u8]>)
where
    I: IntoIterator<Item = S> + Clone,
    S: AsRef<OsStr>,
{
    let theirs = run_bin("sha256sum", args.clone(), cwd, stdin_data);
    let ours = run_bin(RSUM, args, cwd, stdin_data);

    assert_eq!(
        ours.status.success(),
        theirs.status.success(),
        "exit status mismatch:\nsha256sum stderr: {}\nrsum stderr: {}",
        String::from_utf8_lossy(&theirs.stderr),
        String::from_utf8_lossy(&ours.stderr),
    );
    assert_eq!(
        ours.stdout,
        theirs.stdout,
        "stdout mismatch:\nsha256sum: {:?}\nrsum: {:?}",
        String::from_utf8_lossy(&theirs.stdout),
        String::from_utf8_lossy(&ours.stdout),
    );
}

#[test]
fn stdin_no_args_matches_sha256sum() {
    let dir = TempDir::new("stdin_no_args");
    assert_parity::<[&str; 0], &str>([], dir.path(), Some(b"abc"));
    assert_parity::<[&str; 0], &str>([], dir.path(), Some(b""));
}

#[test]
fn stdin_dash_and_mixed_args_match_sha256sum() {
    let dir = TempDir::new("stdin_dash");
    fs::write(dir.path().join("a.txt"), b"hello world\n").unwrap();
    fs::write(dir.path().join("b.txt"), b"second file").unwrap();

    assert_parity(["-"], dir.path(), Some(b"from stdin"));
    assert_parity(["-", "a.txt"], dir.path(), Some(b"before file"));
    assert_parity(["a.txt", "-", "b.txt"], dir.path(), Some(b"in the middle"));
    assert_parity(["-", "-"], dir.path(), Some(b"first dash only"));
}

#[test]
fn literal_dash_file_with_dot_slash_matches_sha256sum() {
    let dir = TempDir::new("literal_dash");
    fs::write(dir.path().join("-"), b"file literally named dash").unwrap();

    assert_parity(["./-"], dir.path(), Some(b"ignored stdin"));
}

#[test]
fn expect_works_with_stdin() {
    let dir = TempDir::new("expect_stdin");
    let abc_hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    let ok = run_bin(RSUM, ["-e", abc_hash], dir.path(), Some(b"abc"));
    assert!(ok.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ok.stdout),
        format!("{abc_hash}  -\n")
    );

    let ok_dash = run_bin(RSUM, ["-e", abc_hash, "-"], dir.path(), Some(b"abc"));
    assert!(ok_dash.status.success());

    let bad = run_bin(RSUM, ["-e", abc_hash, "-"], dir.path(), Some(b"xyz"));
    assert!(!bad.status.success());
}

#[cfg(unix)]
#[test]
fn explicit_symlinks_match_sha256sum() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("explicit_symlinks");
    fs::write(dir.path().join("target.txt"), b"symlink content").unwrap();
    symlink("target.txt", dir.path().join("link.txt")).unwrap();
    symlink("does_not_exist", dir.path().join("broken.txt")).unwrap();
    fs::create_dir(dir.path().join("subdir")).unwrap();
    symlink("subdir", dir.path().join("dir_link")).unwrap();

    // Explicit symlink to file -> followed and hashed
    assert_parity(["link.txt"], dir.path(), None);
    // Explicit broken symlink -> error
    assert_parity(["broken.txt"], dir.path(), None);
    // Explicit symlink to dir without -r -> error (IsADirectory)
    assert_parity(["dir_link"], dir.path(), None);
    // Mix of valid symlink and broken symlink -> hashes valid, exits non-zero
    assert_parity(["link.txt", "broken.txt"], dir.path(), None);
}

#[cfg(unix)]
#[test]
fn recursive_walk_skips_nested_symlinks_and_follows_root_dir_link() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("recursive_symlinks");
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("real.txt"), b"real").unwrap();
    symlink("real.txt", sub.join("nested_link.txt")).unwrap();
    symlink("..", sub.join("loop_link")).unwrap();
    symlink("sub", dir.path().join("root_link")).unwrap();

    // Recursive walk on real dir skips nested symlinks and loops
    let out = run_bin(RSUM, ["-r", "sub"], dir.path(), None);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    assert!(stdout.contains("sub/real.txt"));

    // Recursive walk on explicit root symlink to dir enters it, still skips nested symlinks
    let out_root = run_bin(RSUM, ["-r", "root_link"], dir.path(), None);
    assert!(out_root.status.success());
    let stdout_root = String::from_utf8(out_root.stdout).unwrap();
    assert_eq!(stdout_root.lines().count(), 1);
    assert!(stdout_root.contains("root_link/real.txt"));
}

#[cfg(unix)]
#[test]
fn dev_null_and_fifo_match_sha256sum() {
    let dir = TempDir::new("special_files");
    assert_parity(["/dev/null"], dir.path(), None);

    // Create a named pipe (FIFO) and feed data from a writer thread
    let fifo = dir.path().join("pipe");
    let mkfifo = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(mkfifo.success());

    let payload = b"streamed through fifo".to_vec();
    let fifo_for_sha = fifo.clone();
    let payload_clone = payload.clone();
    let writer1 = std::thread::spawn(move || {
        fs::write(&fifo_for_sha, &payload_clone).unwrap();
    });
    let theirs = run_bin("sha256sum", ["pipe"], dir.path(), None);
    writer1.join().unwrap();

    let fifo_for_rsum = fifo.clone();
    let writer2 = std::thread::spawn(move || {
        fs::write(&fifo_for_rsum, &payload).unwrap();
    });
    let ours = run_bin(RSUM, ["pipe"], dir.path(), None);
    writer2.join().unwrap();

    assert!(theirs.status.success());
    assert!(ours.status.success());
    assert_eq!(ours.stdout, theirs.stdout);
}

#[cfg(unix)]
#[test]
fn formatting_flags_escaping_and_non_utf8_match_sha256sum() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = TempDir::new("format_flags");
    let raw_names: Vec<Vec<u8>> = vec![
        b"plain.txt".to_vec(),
        b"has\\slash.txt".to_vec(),
        b"has\nnewline.txt".to_vec(),
        b"has\rcr.txt".to_vec(),
        b"bad\xffutf8.txt".to_vec(),
    ];

    let os_names: Vec<OsString> = raw_names
        .iter()
        .map(|b| OsString::from_vec(b.clone()))
        .collect();

    for name in &os_names {
        fs::write(dir.path().join(name), b"abc").unwrap();
    }

    let flag_sets: &[&[&str]] = &[
        &[],
        &["-b"],
        &["--binary"],
        &["-t"],
        &["--text"],
        &["-b", "-t"],
        &["-t", "-b"],
        &["--tag"],
        &["--tag", "-b"],
        &["--tag", "-t"],
        &["-z"],
        &["--zero"],
        &["-z", "-b"],
        &["--tag", "-z"],
    ];

    for flags in flag_sets {
        let mut args: Vec<OsString> = flags.iter().map(OsString::from).collect();
        args.extend(os_names.iter().cloned());
        assert_parity(args, dir.path(), None);
    }

    // --tag and -b with stdin
    assert_parity(["--tag"], dir.path(), Some(b"abc"));
    assert_parity(["-b"], dir.path(), Some(b"abc"));
    assert_parity(["-z"], dir.path(), Some(b"abc"));
}

#[cfg(unix)]
#[test]
fn check_mode_formats_and_flags_match_sha256sum() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = TempDir::new("check_mode");
    fs::write(dir.path().join("ok.txt"), b"abc").unwrap();
    fs::write(dir.path().join("bad.txt"), b"xyz").unwrap();
    fs::write(dir.path().join("has\\slash.txt"), b"abc").unwrap();
    fs::write(dir.path().join("has\nline.txt"), b"abc").unwrap();
    let bad_utf8 = OsString::from_vec(b"bad\xffutf8.txt".to_vec());
    fs::write(dir.path().join(&bad_utf8), b"abc").unwrap();

    let h_abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let h_upper = h_abc.to_uppercase();

    // 1. Mixed valid formats (standard, binary, uppercase, BSD --tag, escaped, non-UTF-8, comments, CRLF)
    let mut all_ok = Vec::new();
    all_ok.extend_from_slice(b"# header comment\n\n");
    all_ok.extend_from_slice(format!("{h_abc}  ok.txt\n").as_bytes());
    all_ok.extend_from_slice(format!("{h_upper} *ok.txt\r\n").as_bytes());
    all_ok.extend_from_slice(format!("SHA256 (ok.txt) = {h_abc}\n").as_bytes());
    all_ok.extend_from_slice(format!("\\{h_abc}  has\\\\slash.txt\n").as_bytes());
    all_ok.extend_from_slice(format!("\\SHA256 (has\\nline.txt) = {h_abc}\n").as_bytes());
    all_ok.extend_from_slice(h_abc.as_bytes());
    all_ok.extend_from_slice(b"  bad\xffutf8.txt\n");
    fs::write(dir.path().join("all_ok.sha"), &all_ok).unwrap();

    assert_parity(["-c", "all_ok.sha"], dir.path(), None);
    assert_parity(["-c", "--quiet", "all_ok.sha"], dir.path(), None);
    assert_parity(["-c", "--status", "all_ok.sha"], dir.path(), None);
    assert_parity(["-c", "--strict", "all_ok.sha"], dir.path(), None);
    // Check via stdin (no file arg and explicit -)
    assert_parity(["-c"], dir.path(), Some(&all_ok));
    assert_parity(["-c", "-"], dir.path(), Some(&all_ok));

    // 2. Mismatch cases
    let mismatch = format!("{h_abc}  ok.txt\n{h_abc}  bad.txt\n");
    fs::write(dir.path().join("mismatch.sha"), &mismatch).unwrap();
    for flags in [
        vec!["-c", "mismatch.sha"],
        vec!["-c", "--quiet", "mismatch.sha"],
        vec!["-c", "--status", "mismatch.sha"],
        vec!["-c", "--ignore-missing", "mismatch.sha"],
    ] {
        assert_parity(flags, dir.path(), None);
    }

    // 3. Missing file cases
    let missing = format!("{h_abc}  ok.txt\n{h_abc}  nope.txt\n");
    fs::write(dir.path().join("missing.sha"), &missing).unwrap();
    for flags in [
        vec!["-c", "missing.sha"],
        vec!["-c", "--quiet", "missing.sha"],
        vec!["-c", "--status", "missing.sha"],
        vec!["-c", "--ignore-missing", "missing.sha"],
    ] {
        assert_parity(flags, dir.path(), None);
    }

    // 4. Only missing files (fails even with --ignore-missing)
    let only_missing = format!("{h_abc}  nope.txt\n");
    fs::write(dir.path().join("only_missing.sha"), &only_missing).unwrap();
    for flags in [
        vec!["-c", "only_missing.sha"],
        vec!["-c", "--ignore-missing", "only_missing.sha"],
        vec!["-c", "--status", "--ignore-missing", "only_missing.sha"],
    ] {
        assert_parity(flags, dir.path(), None);
    }

    // 5. Malformed lines (with valid lines vs only malformed vs empty)
    let malformed = format!("garbage\n  # indented\n{h_abc}  ok.txt\n");
    fs::write(dir.path().join("malformed.sha"), &malformed).unwrap();
    for flags in [
        vec!["-c", "malformed.sha"],
        vec!["-c", "--strict", "malformed.sha"],
        vec!["-c", "-w", "malformed.sha"],
        vec!["-c", "--status", "malformed.sha"],
        vec!["-c", "--status", "--strict", "malformed.sha"],
    ] {
        assert_parity(flags, dir.path(), None);
    }

    fs::write(dir.path().join("only_bad.sha"), b"not a checksum\n").unwrap();
    fs::write(dir.path().join("empty.sha"), b"").unwrap();
    assert_parity(["-c", "only_bad.sha"], dir.path(), None);
    assert_parity(["-c", "empty.sha"], dir.path(), None);
}

#[test]
fn check_mode_invalid_flag_combinations_match_sha256sum() {
    let dir = TempDir::new("check_invalid_flags");
    fs::write(dir.path().join("ok.txt"), b"abc").unwrap();

    for flags in [
        vec!["-c", "--tag", "ok.txt"],
        vec!["-c", "-z", "ok.txt"],
        vec!["-c", "-b", "ok.txt"],
        vec!["-c", "-t", "ok.txt"],
        vec!["--quiet", "ok.txt"],
        vec!["--status", "ok.txt"],
        vec!["--strict", "ok.txt"],
        vec!["-w", "ok.txt"],
        vec!["--ignore-missing", "ok.txt"],
    ] {
        assert_parity(flags, dir.path(), None);
    }
}

#[test]
fn roundtrip_rsum_generate_and_verify_with_both_tools() {
    let dir = TempDir::new("roundtrip");
    for i in 0..50 {
        fs::write(
            dir.path().join(format!("file_{i:02}.txt")),
            format!("payload number {i}"),
        )
        .unwrap();
    }

    // Generate recursively with rsum, verify with both sha256sum -c and rsum -c
    let generated = run_bin(RSUM, ["-r", "."], dir.path(), None);
    assert!(generated.status.success());

    let sha_check = run_bin(
        "sha256sum",
        ["-c", "--status"],
        dir.path(),
        Some(&generated.stdout),
    );
    assert!(sha_check.status.success());

    let rsum_check = run_bin(
        RSUM,
        ["-c", "--status"],
        dir.path(),
        Some(&generated.stdout),
    );
    assert!(rsum_check.status.success());

    // Also test --tag roundtrip
    let generated_tag = run_bin(RSUM, ["-r", "--tag", "."], dir.path(), None);
    assert!(generated_tag.status.success());
    assert_parity(["-c"], dir.path(), Some(&generated_tag.stdout));
}

#[test]
fn repeated_boolean_flags_match_sha256sum() {
    let dir = TempDir::new("repeated_flags");
    fs::write(dir.path().join("a.txt"), b"abc").unwrap();

    for flags in [
        vec!["-b", "-b", "a.txt"],
        vec!["-t", "-t", "a.txt"],
        vec!["-b", "-t", "a.txt"],
        vec!["-t", "-b", "a.txt"],
        vec!["-b", "-t", "-b", "a.txt"],
        vec!["-t", "-b", "-t", "a.txt"],
        vec!["-b", "-b", "-t", "a.txt"],
        vec!["-t", "-t", "-b", "a.txt"],
        vec!["-z", "-z", "a.txt"],
        vec!["--tag", "--tag", "a.txt"],
        vec!["--tag", "-t", "-b", "a.txt"],
        vec!["--tag", "-b", "-t", "a.txt"],
        vec!["--tag", "-t", "a.txt"],
    ] {
        assert_parity(flags, dir.path(), None);
    }

    let h_abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let list = format!("{h_abc}  a.txt\n");
    fs::write(dir.path().join("a.sha"), &list).unwrap();

    for flags in [
        vec!["-c", "-c", "a.sha"],
        vec!["-c", "--quiet", "--quiet", "a.sha"],
        vec!["-c", "--status", "--status", "a.sha"],
        vec!["-c", "--strict", "--strict", "a.sha"],
        vec!["-c", "-w", "-w", "a.sha"],
        vec!["-c", "--ignore-missing", "--ignore-missing", "a.sha"],
        vec!["-c", "-b", "-t", "a.sha"],
        vec!["-c", "-t", "-b", "a.sha"],
    ] {
        assert_parity(flags, dir.path(), None);
    }

    // rsum-specific -r -r
    let out = run_bin(RSUM, ["-r", "-r", "."], dir.path(), None);
    assert!(
        out.status.success(),
        "rsum -r -r failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn permissive_check_line_parsing_matches_sha256sum() {
    let dir = TempDir::new("permissive_check");
    fs::write(dir.path().join("a.txt"), b"abc").unwrap();
    let h_abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    // OpenSSL-style tags, leading spaces/tabs, escaped with leading whitespace, tab+mode separators
    let valid_lines = [
        format!("SHA256(a.txt)= {h_abc}\n"),
        format!("SHA256(a.txt) = {h_abc}\n"),
        format!("SHA256 (a.txt)= {h_abc}\n"),
        format!("SHA256 (a.txt) = {h_abc}\n"),
        format!("SHA256(a.txt)={h_abc}\n"),
        format!("SHA256 (a.txt)\t=\t{h_abc}\n"),
        format!("SHA256 (a.txt)  =  {h_abc}\n"),
        format!(" {h_abc}  a.txt\n"),
        format!("\t{h_abc}  a.txt\n"),
        format!(" \t {h_abc}  a.txt\n"),
        format!(" SHA256(a.txt)= {h_abc}\n"),
        format!("\tSHA256 (a.txt) = {h_abc}\n"),
        format!(" \\{h_abc}  a.txt\n"),
        format!("\t\\SHA256(a.txt)= {h_abc}\n"),
        format!("{h_abc}\t a.txt\n"),
        format!("{h_abc}\t*a.txt\n"),
    ];
    let combined: String = valid_lines.concat();
    assert_parity(["-c", "--strict"], dir.path(), Some(combined.as_bytes()));

    // BSD reversed single-space/tab separator works on its own (or after BSD tags)
    let bsd_reversed_lines = format!("SHA256(a.txt)= {h_abc}\n{h_abc} a.txt\n{h_abc}\ta.txt\n");
    assert_parity(
        ["-c", "--strict"],
        dir.path(),
        Some(bsd_reversed_lines.as_bytes()),
    );

    // Edge cases that MUST be treated as malformed just like GNU sha256sum
    let malformed_cases = [
        format!("   \n{h_abc}  a.txt\n"),
        format!("\t\n{h_abc}  a.txt\n"),
        format!("  # indented comment\n{h_abc}  a.txt\n"),
        format!("\t# tabbed comment\n{h_abc}  a.txt\n"),
        format!("\\ {h_abc}  a.txt\n{h_abc}  a.txt\n"),
        format!("SHA256  (a.txt) = {h_abc}\n{h_abc}  a.txt\n"),
        format!("SHA256\t(a.txt) = {h_abc}\n{h_abc}  a.txt\n"),
        format!("SHA256 (a.txt) = {h_abc} \n{h_abc}  a.txt\n"),
        // Single-space separator after a two-char GNU separator is malformed
        format!("{h_abc}  a.txt\n{h_abc} a.txt\n"),
    ];
    for case in malformed_cases {
        assert_parity(["-c"], dir.path(), Some(case.as_bytes()));
        assert_parity(["-c", "--strict"], dir.path(), Some(case.as_bytes()));
    }
}

#[cfg(unix)]
#[test]
fn broken_pipe_exits_quietly_without_stderr() {
    use std::io::{BufRead, BufReader, Read};

    let dir = TempDir::new("broken_pipe");
    let mut checklist = String::new();
    let h_abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    // Create enough files so output exceeds BufWriter's 8 KiB buffer and triggers write BrokenPipe
    for i in 0..400 {
        let name = format!("file_{i:04}.txt");
        fs::write(dir.path().join(&name), b"abc").unwrap();
        checklist.push_str(&format!("{h_abc}  {name}\n"));
    }
    fs::write(dir.path().join("list.sha"), &checklist).unwrap();

    // 1. Generate mode (-r .): read 1 line then drop stdout pipe (tests write BrokenPipe)
    let mut child = Command::new(RSUM)
        .args(["-r", "."])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rsum -r");
    {
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut first_line = String::new();
        let n = reader.read_line(&mut first_line).expect("read first line");
        assert!(n > 0);
        // Dropping `reader` closes the read end of stdout.
    }
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr pipe")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    let status = child.wait().expect("wait rsum -r");
    assert!(
        status.success(),
        "unexpected failure: {status}, stderr={stderr:?}"
    );
    assert!(
        stderr.is_empty(),
        "expected empty stderr on BrokenPipe, got: {stderr:?}"
    );

    // 2. Generate mode (single file): close stdout before reading (tests flush BrokenPipe)
    let mut child = Command::new(RSUM)
        .args(["file_0000.txt"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rsum single");
    drop(child.stdout.take());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr pipe")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    let status = child.wait().expect("wait rsum single");
    assert!(
        status.success(),
        "unexpected failure: {status}, stderr={stderr:?}"
    );
    assert!(
        stderr.is_empty(),
        "expected empty stderr on flush BrokenPipe, got: {stderr:?}"
    );

    // 3. Check mode (-c list.sha): read 1 line then drop stdout pipe (tests check write BrokenPipe)
    let mut child = Command::new(RSUM)
        .args(["-c", "list.sha"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rsum -c");
    {
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut first_line = String::new();
        let n = reader.read_line(&mut first_line).expect("read first line");
        assert!(n > 0);
    }
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr pipe")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    let status = child.wait().expect("wait rsum -c");
    assert!(
        status.success(),
        "unexpected failure: {status}, stderr={stderr:?}"
    );
    assert!(
        stderr.is_empty(),
        "expected empty stderr on check BrokenPipe, got: {stderr:?}"
    );

    // 4. Check mode (single entry): close stdout before reading (tests check flush BrokenPipe)
    fs::write(
        dir.path().join("one.sha"),
        format!("{h_abc}  file_0000.txt\n"),
    )
    .unwrap();
    let mut child = Command::new(RSUM)
        .args(["-c", "one.sha"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rsum -c single");
    drop(child.stdout.take());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr pipe")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    let status = child.wait().expect("wait rsum -c single");
    assert!(
        status.success(),
        "unexpected failure: {status}, stderr={stderr:?}"
    );
    assert!(
        stderr.is_empty(),
        "expected empty stderr on check flush BrokenPipe, got: {stderr:?}"
    );
}
