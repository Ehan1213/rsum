use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const RSUM: &str = env!("CARGO_BIN_EXE_rsum");
const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const BLAKE3_ABC: &str = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";
const XXH3_ABC: &str = "78af5f94892f3950";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rsum_json_{}_{}_{}", label, std::process::id(), id));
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

fn run_rsum(args: &[&str], cwd: &Path, stdin_data: Option<&[u8]>) -> Output {
    let mut cmd = Command::new(RSUM);
    cmd.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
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

fn validate_json_with_python(payload: &[u8], script: &str) {
    let mut child = Command::new("python3")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn python3");
    child.stdin.as_mut().unwrap().write_all(payload).unwrap();
    let out = child.wait_with_output().expect("wait python3");
    assert!(
        out.status.success(),
        "python3 JSON validation failed:\nstdout={}\nstderr={}\npayload={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(payload)
    );
}

#[test]
fn json_and_jsonl_hash_mode_special_chars_and_errors() {
    let dir = TempDir::new("hash_mode");
    fs::write(dir.path().join("a.txt"), b"abc").unwrap();

    #[cfg(unix)]
    let tricky_name = "quote\"back\\line\n.txt";
    #[cfg(not(unix))]
    let tricky_name = "plain.txt";
    fs::write(dir.path().join(tricky_name), b"abc").unwrap();

    // --json array with valid files + missing file error
    let json_out = run_rsum(
        &["--json", "a.txt", tricky_name, "missing.txt"],
        dir.path(),
        None,
    );
    assert!(
        !json_out.status.success(),
        "missing file must still exit non-zero"
    );
    validate_json_with_python(
        &json_out.stdout,
        &format!(
            r#"
import json, sys
data = json.load(sys.stdin)
assert isinstance(data, list) and len(data) == 3, data
assert data[0] == {{"path": "a.txt", "algorithm": "sha256", "hash": "{SHA256_ABC}"}}, data[0]
assert data[1]["algorithm"] == "sha256" and data[1]["hash"] == "{SHA256_ABC}", data[1]
assert data[2]["path"] == "missing.txt" and data[2]["hash"] is None and isinstance(data[2]["error"], str) and data[2]["error"], data[2]
"#,
        ),
    );
    #[cfg(unix)]
    validate_json_with_python(
        &json_out.stdout,
        r#"
import json, sys
data = json.load(sys.stdin)
assert data[1]["path"] == 'quote"back\\line\n.txt', repr(data[1]["path"])
"#,
    );

    // --jsonl streaming output with -a blake3 and -r
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("one.txt"), b"abc").unwrap();
    fs::write(sub.join("two.txt"), b"abc").unwrap();

    let jsonl_out = run_rsum(
        &["-a", "blake3", "-r", "--jsonl", "sub", "missing_dir"],
        dir.path(),
        None,
    );
    assert!(!jsonl_out.status.success());
    validate_json_with_python(
        &jsonl_out.stdout,
        &format!(
            r#"
import json, sys
lines = [l for l in sys.stdin.read().splitlines() if l]
assert len(lines) == 3, lines
objs = [json.loads(l) for l in lines]
by_path = {{o["path"]: o for o in objs}}
assert by_path["sub/one.txt"] == {{"path": "sub/one.txt", "algorithm": "blake3", "hash": "{BLAKE3_ABC}"}}
assert by_path["sub/two.txt"] == {{"path": "sub/two.txt", "algorithm": "blake3", "hash": "{BLAKE3_ABC}"}}
assert by_path["missing_dir"]["hash"] is None and by_path["missing_dir"]["algorithm"] == "blake3"
assert isinstance(by_path["missing_dir"]["error"], str) and by_path["missing_dir"]["error"]
"#,
        ),
    );

    // Empty directory emits valid empty JSON array (`[]`) and empty JSONL
    let empty_dir = dir.path().join("empty_dir");
    fs::create_dir(&empty_dir).unwrap();
    let empty_json = run_rsum(&["-r", "--json", "empty_dir"], dir.path(), None);
    assert!(empty_json.status.success());
    assert_eq!(String::from_utf8(empty_json.stdout).unwrap(), "[]\n");

    let empty_jsonl = run_rsum(&["-r", "--jsonl", "empty_dir"], dir.path(), None);
    assert!(empty_jsonl.status.success());
    assert_eq!(String::from_utf8(empty_jsonl.stdout).unwrap(), "");

    // --json --jsonl last flag wins
    let override_out = run_rsum(&["--json", "--jsonl", "a.txt"], dir.path(), None);
    assert!(override_out.status.success());
    let text = String::from_utf8(override_out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(text.starts_with('{'));
}

#[test]
fn json_and_jsonl_check_mode_statuses_and_flags() {
    let dir = TempDir::new("check_mode");
    fs::write(dir.path().join("ok.txt"), b"abc").unwrap();
    fs::write(dir.path().join("bad.txt"), b"xyz").unwrap();

    let manifest = format!(
        "SHA256 (ok.txt) = {SHA256_ABC}\n\
         BLAKE3 (bad.txt) = {BLAKE3_ABC}\n\
         XXH3 (gone.txt) = {XXH3_ABC}\n"
    );
    fs::write(dir.path().join("sums.txt"), &manifest).unwrap();

    // --json with ok + mismatch + error
    let out = run_rsum(&["-c", "--json", "sums.txt"], dir.path(), None);
    assert!(!out.status.success());
    validate_json_with_python(
        &out.stdout,
        r#"
import json, sys
data = json.load(sys.stdin)
assert len(data) == 3, data
assert data[0] == {"path": "ok.txt", "algorithm": "sha256", "status": "ok"}
assert data[1] == {"path": "bad.txt", "algorithm": "blake3", "status": "mismatch"}
assert data[2]["path"] == "gone.txt"
assert data[2]["algorithm"] == "xxh3"
assert data[2]["status"] == "error"
assert isinstance(data[2]["error"], str) and data[2]["error"]
"#,
    );

    // --jsonl with --quiet suppresses "ok"
    let quiet_out = run_rsum(&["-c", "--jsonl", "--quiet", "sums.txt"], dir.path(), None);
    assert!(!quiet_out.status.success());
    validate_json_with_python(
        &quiet_out.stdout,
        r#"
import json, sys
objs = [json.loads(l) for l in sys.stdin.read().splitlines() if l]
assert len(objs) == 2, objs
assert [o["status"] for o in objs] == ["mismatch", "error"]
"#,
    );

    // --ignore-missing skips missing files cleanly
    let ok_and_missing = format!(
        "SHA256 (ok.txt) = {SHA256_ABC}\n\
         XXH3 (gone.txt) = {XXH3_ABC}\n"
    );
    let ignore_out = run_rsum(
        &["-c", "--json", "--ignore-missing"],
        dir.path(),
        Some(ok_and_missing.as_bytes()),
    );
    assert!(
        ignore_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ignore_out.stderr)
    );
    validate_json_with_python(
        &ignore_out.stdout,
        r#"
import json, sys
data = json.load(sys.stdin)
assert data == [{"path": "ok.txt", "algorithm": "sha256", "status": "ok"}], data
"#,
    );

    // --quiet when all OK yields empty JSON array
    let all_ok = format!("SHA256 (ok.txt) = {SHA256_ABC}\n");
    let quiet_ok = run_rsum(
        &["-c", "--json", "--quiet"],
        dir.path(),
        Some(all_ok.as_bytes()),
    );
    assert!(quiet_ok.status.success());
    assert_eq!(String::from_utf8(quiet_ok.stdout).unwrap(), "[]\n");

    // --status emits nothing even with --json
    let status_out = run_rsum(
        &["-c", "--json", "--status"],
        dir.path(),
        Some(all_ok.as_bytes()),
    );
    assert!(status_out.status.success());
    assert!(status_out.stdout.is_empty());
    assert!(status_out.stderr.is_empty());
}

#[test]
fn json_and_jsonl_tree_mode_array_and_lines() {
    let dir = TempDir::new("tree_json");
    let d1 = dir.path().join("d1");
    let d2 = dir.path().join("d2");
    fs::create_dir(&d1).unwrap();
    fs::create_dir(&d2).unwrap();
    fs::write(d1.join("a.txt"), b"abc").unwrap();
    fs::write(d1.join("b.txt"), b"def").unwrap();
    fs::write(d2.join("only.txt"), b"123").unwrap();

    // --json is always a JSON array (even with 1 root, and with 2 roots)
    let single = run_rsum(&["--tree", "--json", "d1"], dir.path(), None);
    assert!(single.status.success());
    validate_json_with_python(
        &single.stdout,
        r#"
import json, sys
data = json.load(sys.stdin)
assert isinstance(data, list) and len(data) == 1, data
assert data[0]["root"] == "d1"
assert data[0]["algorithm"] == "sha256"
assert len(data[0]["hash"]) == 64
assert data[0]["files"] == 2
"#,
    );

    let multi = run_rsum(
        &["--tree", "-a", "xxh3", "--jsonl", "d1", "d2"],
        dir.path(),
        None,
    );
    assert!(multi.status.success());
    validate_json_with_python(
        &multi.stdout,
        r#"
import json, sys
objs = [json.loads(l) for l in sys.stdin.read().splitlines() if l]
assert len(objs) == 2, objs
assert objs[0]["root"] == "d1" and objs[0]["algorithm"] == "xxh3" and len(objs[0]["hash"]) == 16 and objs[0]["files"] == 2
assert objs[1]["root"] == "d2" and objs[1]["algorithm"] == "xxh3" and len(objs[1]["hash"]) == 16 and objs[1]["files"] == 1
"#,
    );
}

#[test]
fn sort_produces_identical_deterministic_output_across_runs() {
    let dir = TempDir::new("sort_determinism");
    let root = dir.path().join("many");
    for sub in ["z_dir", "a_dir", "m_dir/inner"] {
        fs::create_dir_all(root.join(sub)).unwrap();
    }
    for i in 0..30 {
        let sub = match i % 3 {
            0 => "z_dir",
            1 => "a_dir",
            _ => "m_dir/inner",
        };
        fs::write(
            root.join(sub).join(format!("file_{i:02}.txt")),
            format!("payload-{i}"),
        )
        .unwrap();
    }

    let first = run_rsum(&["-r", "-S", "-j", "1", "many"], dir.path(), None);
    assert!(first.status.success());
    let baseline = String::from_utf8(first.stdout).unwrap();
    let paths: Vec<&str> = baseline
        .lines()
        .map(|l| l.split_once("  ").unwrap().1)
        .collect();
    assert_eq!(paths.len(), 30);
    let mut expected_sorted = paths.clone();
    expected_sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    assert_eq!(paths, expected_sorted, "output must be in byte order");

    for _ in 0..5 {
        let run = run_rsum(&["-r", "-S", "-j", "8", "many"], dir.path(), None);
        assert!(run.status.success());
        assert_eq!(String::from_utf8(run.stdout).unwrap(), baseline);
    }

    // Sorted JSON array is also deterministic
    let j1 = run_rsum(&["-r", "-S", "--json", "-j", "1", "many"], dir.path(), None);
    let j8 = run_rsum(&["-r", "-S", "--json", "-j", "8", "many"], dir.path(), None);
    assert!(j1.status.success() && j8.status.success());
    assert_eq!(j1.stdout, j8.stdout);
}

#[test]
fn incompatible_json_and_sort_flags_rejected() {
    let dir = TempDir::new("json_conflicts");
    fs::write(dir.path().join("a.txt"), b"abc").unwrap();

    for args in [
        vec!["--json", "--tag", "a.txt"],
        vec!["--jsonl", "--tag", "a.txt"],
        vec!["--json", "-z", "a.txt"],
        vec!["--jsonl", "-z", "a.txt"],
        vec!["--json", "-b", "a.txt"],
        vec!["--json", "-t", "a.txt"],
        vec!["--jsonl", "-b", "a.txt"],
        vec!["--jsonl", "-t", "a.txt"],
        vec!["-c", "-S", "a.txt"],
    ] {
        let out = run_rsum(&args, dir.path(), None);
        assert!(!out.status.success(), "expected failure for args {args:?}");
    }
}
