use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const RSUM: &str = env!("CARGO_BIN_EXE_rsum");

const SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

const BLAKE3_EMPTY: &str = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
const BLAKE3_ABC: &str = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";

const XXH3_EMPTY: &str = "2d06800538d394c2";
const XXH3_ABC: &str = "78af5f94892f3950";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rsum_algo_{}_{}_{}", label, std::process::id(), id));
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

fn run_bin(bin: &str, args: &[&str], cwd: &Path, stdin_data: Option<&[u8]>) -> Output {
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
    child.wait_with_output().expect("wait")
}

#[test]
fn algorithms_hash_files_stdin_tag_expect_and_check_roundtrips() {
    let dir = TempDir::new("all_algos");
    fs::write(dir.path().join("empty.txt"), b"").unwrap();
    fs::write(dir.path().join("abc.txt"), b"abc").unwrap();
    let large: Vec<u8> = (0..(300 * 1024 + 31)).map(|i| (i % 251) as u8).collect();
    fs::write(dir.path().join("large.bin"), &large).unwrap();

    let cases = [
        ("sha256", "SHA256", SHA256_EMPTY, SHA256_ABC),
        ("blake3", "BLAKE3", BLAKE3_EMPTY, BLAKE3_ABC),
        ("xxh3", "XXH3", XXH3_EMPTY, XXH3_ABC),
    ];

    for (cli_name, tag_name, empty_hex, abc_hex) in cases {
        // 1. Files
        let out = run_bin(
            RSUM,
            &["-a", cli_name, "empty.txt", "abc.txt"],
            dir.path(),
            None,
        );
        assert!(
            out.status.success(),
            "{cli_name} file hash failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{empty_hex}  empty.txt\n{abc_hex}  abc.txt\n")
        );

        // 2. Stdin
        let stdin_out = run_bin(RSUM, &["-a", cli_name], dir.path(), Some(b"abc"));
        assert!(stdin_out.status.success());
        assert_eq!(
            String::from_utf8(stdin_out.stdout).unwrap(),
            format!("{abc_hex}  -\n")
        );

        // 3. --tag format
        let tag_out = run_bin(
            RSUM,
            &["-a", cli_name, "--tag", "abc.txt"],
            dir.path(),
            None,
        );
        assert!(tag_out.status.success());
        assert_eq!(
            String::from_utf8(tag_out.stdout).unwrap(),
            format!("{tag_name} (abc.txt) = {abc_hex}\n")
        );

        // 4. --expect (bare and prefixed)
        let expect_ok = run_bin(
            RSUM,
            &[
                "-a",
                cli_name,
                "-e",
                &format!("{cli_name}:{abc_hex}"),
                "abc.txt",
            ],
            dir.path(),
            None,
        );
        assert!(expect_ok.status.success());

        let expect_upper = run_bin(
            RSUM,
            &[
                "-a",
                cli_name,
                "-e",
                &format!("  {tag_name}: {abc_hex}  "),
                "abc.txt",
            ],
            dir.path(),
            None,
        );
        assert!(expect_upper.status.success());

        let expect_bad = run_bin(
            RSUM,
            &["-a", cli_name, "-e", empty_hex, "abc.txt"],
            dir.path(),
            None,
        );
        assert!(!expect_bad.status.success());

        // 5. Large file (>256 KiB) matches stdin streaming and roundtrips through -c
        let large_file_out = run_bin(RSUM, &["-a", cli_name, "large.bin"], dir.path(), None);
        assert!(large_file_out.status.success());
        let large_stdin_out = run_bin(RSUM, &["-a", cli_name], dir.path(), Some(&large));
        assert!(large_stdin_out.status.success());
        let file_digest = String::from_utf8(large_file_out.stdout.clone())
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        let stdin_digest = String::from_utf8(large_stdin_out.stdout)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        assert_eq!(
            file_digest, stdin_digest,
            "{cli_name} file vs stdin mismatch on large payload"
        );

        // GNU format -c roundtrip requires -a <algo> for non-default algos
        let gen_gnu = run_bin(
            RSUM,
            &["-a", cli_name, "empty.txt", "abc.txt", "large.bin"],
            dir.path(),
            None,
        );
        assert!(gen_gnu.status.success());
        let chk_gnu = run_bin(
            RSUM,
            &["-c", "-a", cli_name, "--strict"],
            dir.path(),
            Some(&gen_gnu.stdout),
        );
        assert!(
            chk_gnu.status.success(),
            "{cli_name} GNU -c failed: {}",
            String::from_utf8_lossy(&chk_gnu.stderr)
        );

        // --tag format -c roundtrip works both with auto-detection (no -a) and forced -a
        let gen_tag = run_bin(
            RSUM,
            &["-a", cli_name, "--tag", "empty.txt", "abc.txt", "large.bin"],
            dir.path(),
            None,
        );
        assert!(gen_tag.status.success());
        let chk_auto = run_bin(RSUM, &["-c", "--strict"], dir.path(), Some(&gen_tag.stdout));
        assert!(
            chk_auto.status.success(),
            "{cli_name} auto-detected --tag -c failed: {}",
            String::from_utf8_lossy(&chk_auto.stderr)
        );
        let chk_forced = run_bin(
            RSUM,
            &["-c", "-a", cli_name, "--strict"],
            dir.path(),
            Some(&gen_tag.stdout),
        );
        assert!(
            chk_forced.status.success(),
            "{cli_name} forced --tag -c failed: {}",
            String::from_utf8_lossy(&chk_forced.stderr)
        );
    }

    // Repeated -a overrides earlier value (last wins)
    let override_out = run_bin(
        RSUM,
        &["-a", "sha256", "-a", "xxh3", "abc.txt"],
        dir.path(),
        None,
    );
    assert!(override_out.status.success());
    assert_eq!(
        String::from_utf8(override_out.stdout).unwrap(),
        format!("{XXH3_ABC}  abc.txt\n")
    );
}

#[test]
fn check_auto_detects_mixed_tag_manifest_and_enforces_explicit_algo() {
    let dir = TempDir::new("mixed_tags");
    fs::write(dir.path().join("f1.txt"), b"abc").unwrap();
    fs::write(dir.path().join("f2.txt"), b"abc").unwrap();
    fs::write(dir.path().join("f3.txt"), b"abc").unwrap();

    let manifest = format!(
        "SHA256 (f1.txt) = {SHA256_ABC}\n\
         BLAKE3 (f2.txt) = {BLAKE3_ABC}\n\
         XXH3 (f3.txt) = {XXH3_ABC}\n"
    );
    fs::write(dir.path().join("mixed.sum"), &manifest).unwrap();

    // Without -a: auto-detects all 3 algorithms and succeeds under --strict
    let auto = run_bin(RSUM, &["-c", "--strict", "mixed.sum"], dir.path(), None);
    assert!(
        auto.status.success(),
        "mixed manifest auto-detect failed: {}",
        String::from_utf8_lossy(&auto.stderr)
    );
    assert_eq!(
        String::from_utf8(auto.stdout).unwrap(),
        "f1.txt: OK\nf2.txt: OK\nf3.txt: OK\n"
    );

    // With -a sha256: rejects non-SHA256 lines as improperly formatted
    let forced_strict = run_bin(
        RSUM,
        &["-c", "-a", "sha256", "--strict", "mixed.sum"],
        dir.path(),
        None,
    );
    assert!(!forced_strict.status.success());
    assert_eq!(
        String::from_utf8(forced_strict.stdout).unwrap(),
        "f1.txt: OK\n"
    );
    let err = String::from_utf8(forced_strict.stderr).unwrap();
    assert!(
        err.contains("2 lines are improperly formatted"),
        "expected 2 malformed lines warning, got: {err}"
    );

    // With -a blake3: only BLAKE3 line is accepted
    let forced_b3 = run_bin(
        RSUM,
        &["-c", "-a", "blake3", "--strict", "mixed.sum"],
        dir.path(),
        None,
    );
    assert!(!forced_b3.status.success());
    assert_eq!(String::from_utf8(forced_b3.stdout).unwrap(), "f2.txt: OK\n");
}

#[test]
fn blake3_matches_b3sum_when_installed() {
    if Command::new("b3sum")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_err()
    {
        return;
    }

    let dir = TempDir::new("b3sum_parity");
    fs::write(dir.path().join("small.txt"), b"hello blake3 world\n").unwrap();
    let large: Vec<u8> = (0..(300 * 1024 + 99)).map(|i| (i % 251) as u8).collect();
    fs::write(dir.path().join("large.bin"), &large).unwrap();

    for file in ["small.txt", "large.bin"] {
        let theirs = run_bin("b3sum", &[file], dir.path(), None);
        let ours = run_bin(RSUM, &["-a", "blake3", file], dir.path(), None);
        assert!(theirs.status.success());
        assert!(ours.status.success());
        assert_eq!(
            ours.stdout,
            theirs.stdout,
            "b3sum parity mismatch for {file}:\nb3sum: {:?}\nrsum: {:?}",
            String::from_utf8_lossy(&theirs.stdout),
            String::from_utf8_lossy(&ours.stdout),
        );
    }
}
