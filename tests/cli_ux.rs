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
        let dir =
            std::env::temp_dir().join(format!("rsum_ux_{}_{}_{}", label, std::process::id(), id));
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

fn run_rsum(args: &[&str], cwd: &Path, stdin_data: Option<&[u8]>, envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(RSUM);
    cmd.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().expect("spawn rsum");
    if let Some(data) = stdin_data {
        child.stdin.as_mut().unwrap().write_all(data).unwrap();
    }
    child.wait_with_output().expect("wait")
}

#[test]
fn color_modes_and_no_color_behave_cleanly() {
    let dir = TempDir::new("color");
    fs::write(dir.path().join("a.txt"), b"abc").unwrap();
    let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    // Piped auto -> no ANSI
    let auto_out = run_rsum(&["a.txt"], dir.path(), None, &[]);
    assert!(auto_out.status.success());
    assert!(!auto_out.stdout.contains(&0x1b));

    // --color always -> ANSI dim around digest
    let always_out = run_rsum(&["--color", "always", "a.txt"], dir.path(), None, &[]);
    assert!(always_out.status.success());
    let s = String::from_utf8(always_out.stdout).unwrap();
    assert!(s.contains("\x1b[2m"));
    assert!(s.contains("a.txt"));

    // -z disables ANSI even with --color always
    let zero_out = run_rsum(&["--color", "always", "-z", "a.txt"], dir.path(), None, &[]);
    assert!(zero_out.status.success());
    assert!(!zero_out.stdout.contains(&0x1b));

    // Check mode with --color always colors OK green and FAILED red
    let ok_line = format!("{h}  a.txt\n");
    let chk_ok = run_rsum(
        &["-c", "--color", "always"],
        dir.path(),
        Some(ok_line.as_bytes()),
        &[],
    );
    assert!(chk_ok.status.success());
    assert!(
        String::from_utf8(chk_ok.stdout)
            .unwrap()
            .contains("\x1b[32mOK\x1b[0m")
    );

    let bad_line = format!("{}  a.txt\n", "0".repeat(64));
    let chk_bad = run_rsum(
        &["-c", "--color", "always"],
        dir.path(),
        Some(bad_line.as_bytes()),
        &[],
    );
    assert!(!chk_bad.status.success());
    assert!(
        String::from_utf8(chk_bad.stdout)
            .unwrap()
            .contains("\x1b[1;31mFAILED\x1b[0m")
    );
    assert!(
        String::from_utf8(chk_bad.stderr)
            .unwrap()
            .contains("\x1b[33mWARNING:\x1b[0m")
    );

    // NO_COLOR overrides CLICOLOR_FORCE in auto mode
    let no_color = run_rsum(
        &["a.txt"],
        dir.path(),
        None,
        &[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")],
    );
    assert!(!no_color.stdout.contains(&0x1b));
}

#[cfg(unix)]
#[test]
fn symlink_summary_by_default_and_line_by_line_with_verbose() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("symlink_summary");
    let sub = dir.path().join("tree");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("real.txt"), b"hello").unwrap();
    symlink("real.txt", sub.join("link1.txt")).unwrap();
    symlink("real.txt", sub.join("link2.txt")).unwrap();

    // Default: summary line only, no per-symlink listing
    let quiet_run = run_rsum(&["-r", "tree"], dir.path(), None, &[]);
    assert!(quiet_run.status.success());
    let err = String::from_utf8(quiet_run.stderr).unwrap();
    assert_eq!(
        err.lines().count(),
        1,
        "expected 1 summary line, got: {err}"
    );
    assert!(err.contains("skipped 2 symlinks"));
    assert!(!err.contains("link1.txt"));

    // -v: summary line + each skipped symlink path
    let verbose_run = run_rsum(&["-r", "-v", "tree"], dir.path(), None, &[]);
    assert!(verbose_run.status.success());
    let verr = String::from_utf8(verbose_run.stderr).unwrap();
    assert_eq!(
        verr.lines().count(),
        3,
        "expected summary + 2 links, got: {verr}"
    );
    assert!(verr.contains("skipped 2 symlinks:"));
    assert!(verr.contains("link1.txt"));
    assert!(verr.contains("link2.txt"));
}

#[test]
fn ergonomic_expect_and_grouped_help() {
    let dir = TempDir::new("expect_ux");
    fs::write(dir.path().join("a.txt"), b"abc").unwrap();
    let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    let ok = run_rsum(
        &["-e", &format!("  SHA256: {h}  "), "a.txt"],
        dir.path(),
        None,
        &[],
    );
    assert!(ok.status.success());

    let bad = run_rsum(&["-e", "deadbeef", "a.txt"], dir.path(), None, &[]);
    assert!(!bad.status.success());
    let err = String::from_utf8(bad.stderr).unwrap();
    assert!(err.contains("expected: deadbeef"));
    assert!(err.contains(&format!("actual:   {h}")));

    let help = run_rsum(&["--help"], dir.path(), None, &[]);
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    assert!(help_text.contains("Hashing:"));
    assert!(help_text.contains("Directory Traversal:"));
    assert!(help_text.contains("Output Formatting:"));
    assert!(help_text.contains("Verification:"));
    assert!(help_text.contains("Examples:"));
}

#[test]
fn progress_never_and_always_keep_stdout_pure() {
    use std::time::Duration;

    let dir = TempDir::new("progress");
    fs::write(dir.path().join("a.txt"), b"abc").unwrap();
    let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    // --progress never produces empty stderr and pure stdout
    let never_out = run_rsum(&["--progress", "never", "a.txt"], dir.path(), None, &[]);
    assert!(never_out.status.success());
    assert_eq!(
        String::from_utf8(never_out.stdout).unwrap(),
        format!("{h}  a.txt\n")
    );
    assert!(never_out.stderr.is_empty());

    // Repeated --progress overrides earlier flag (last wins)
    let override_out = run_rsum(
        &["--progress", "always", "--progress", "never", "a.txt"],
        dir.path(),
        None,
        &[],
    );
    assert!(override_out.status.success());
    assert_eq!(
        String::from_utf8(override_out.stdout).unwrap(),
        format!("{h}  a.txt\n")
    );
    assert!(override_out.stderr.is_empty());

    // --progress always on a >250ms stdin stream renders progress to stderr while keeping stdout 100% pure
    let mut child = Command::new(RSUM)
        .args(["--progress", "always"])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rsum --progress always");
    {
        let mut stdin = child.stdin.take().expect("stdin pipe");
        stdin.write_all(b"ab").unwrap();
        stdin.flush().unwrap();
        std::thread::sleep(Duration::from_millis(350));
        stdin.write_all(b"c").unwrap();
        stdin.flush().unwrap();
    }
    let output = child.wait_with_output().expect("wait");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("{h}  -\n"),
        "stdout must remain 100% pure even when --progress always renders to stderr"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("\r\x1b[2K") && stderr.contains("2 B"),
        "expected debounced progress line on stderr, got: {stderr:?}"
    );
    assert!(
        stderr.ends_with("\r\x1b[2K"),
        "expected progress line to be cleared on finish, got: {stderr:?}"
    );
}

#[test]
fn shell_completions_generate_for_all_major_shells() {
    let dir = TempDir::new("completions");
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let out = run_rsum(&["--completions", shell], dir.path(), None, &[]);
        assert!(
            out.status.success(),
            "rsum --completions {shell} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let script = String::from_utf8(out.stdout).expect("completion script should be UTF-8");
        assert!(
            !script.trim().is_empty(),
            "expected non-empty completion script for {shell}"
        );
        assert!(
            script.contains("rsum"),
            "expected completion script for {shell} to mention rsum"
        );
        if shell == "fish" {
            assert!(
                script.contains("-l algo") && script.contains("-l tree"),
                "expected fish completion script to mention algo and tree options"
            );
        } else {
            assert!(
                script.contains("--algo") && script.contains("--tree"),
                "expected {shell} completion script to mention --algo and --tree"
            );
        }
    }
}
