use std::fs;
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
            std::env::temp_dir().join(format!("rsum_tree_{}_{}_{}", label, std::process::id(), id));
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

fn run_rsum(args: &[&str], cwd: &Path) -> Output {
    Command::new(RSUM)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run rsum")
}

fn extract_single_hash(output: &Output) -> String {
    assert!(
        output.status.success(),
        "rsum failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout.clone()).expect("utf8 stdout");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "expected 1 line, got: {stdout:?}");
    let (hash, _) = lines[0].split_once("  ").expect("standard digest line");
    hash.to_string()
}

fn populate_sample_tree(root: &Path) {
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("README.md"), b"hello world\n").unwrap();
    fs::write(root.join("src/main.rs"), b"fn main() {}\n").unwrap();
    fs::write(root.join("src/sub/mod.rs"), b"pub const X: u32 = 42;\n").unwrap();
    fs::write(root.join("docs/guide.txt"), b"guide contents\n").unwrap();
}

#[test]
fn tree_digest_is_deterministic_across_threads_and_root_names() {
    let dir = TempDir::new("determinism");
    let dir_a = dir.path().join("dir_a");
    let dir_b = dir.path().join("dir_b");
    populate_sample_tree(&dir_a);
    populate_sample_tree(&dir_b);

    let h_a_j1 = extract_single_hash(&run_rsum(&["--tree", "-j", "1", "dir_a"], dir.path()));
    let h_a_j8 = extract_single_hash(&run_rsum(&["--tree", "-j", "8", "dir_a"], dir.path()));
    let h_b_j8 = extract_single_hash(&run_rsum(&["--tree", "-j", "8", "dir_b"], dir.path()));
    let h_a_dot = extract_single_hash(&run_rsum(&["--tree", "./dir_a/"], dir.path()));

    assert_eq!(h_a_j1.len(), 64);
    assert_eq!(h_a_j1, h_a_j8, "digest must not depend on thread count");
    assert_eq!(h_a_j1, h_b_j8, "digest must not depend on root dir name");
    assert_eq!(
        h_a_j1, h_a_dot,
        "digest must not depend on ./ or trailing /"
    );
}

#[test]
fn tree_digest_changes_on_edit_rename_and_move() {
    let dir = TempDir::new("sensitivity");
    let root = dir.path().join("proj");
    populate_sample_tree(&root);

    let baseline = extract_single_hash(&run_rsum(&["--tree", "proj"], dir.path()));

    // Edit file content
    fs::write(root.join("src/main.rs"), b"fn main() { println!(); }\n").unwrap();
    let edited = extract_single_hash(&run_rsum(&["--tree", "proj"], dir.path()));
    assert_ne!(baseline, edited);

    // Restore original content -> digest returns to exact baseline
    fs::write(root.join("src/main.rs"), b"fn main() {}\n").unwrap();
    assert_eq!(
        extract_single_hash(&run_rsum(&["--tree", "proj"], dir.path())),
        baseline
    );

    // Rename file (same content, different name)
    fs::rename(root.join("docs/guide.txt"), root.join("docs/manual.txt")).unwrap();
    let renamed = extract_single_hash(&run_rsum(&["--tree", "proj"], dir.path()));
    assert_ne!(baseline, renamed);

    // Move file to another directory (same filename & content, different relative path)
    fs::rename(root.join("docs/manual.txt"), root.join("src/guide.txt")).unwrap();
    let moved = extract_single_hash(&run_rsum(&["--tree", "proj"], dir.path()));
    assert_ne!(baseline, moved);
    assert_ne!(renamed, moved);
}

#[test]
fn tree_supports_algorithms_filters_expect_and_empty_dir() {
    let dir = TempDir::new("algos_filters_expect");
    let root = dir.path().join("repo");
    populate_sample_tree(&root);
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    fs::write(root.join("debug.log"), b"ignored noise").unwrap();

    // Multi-algorithm support
    let sha = extract_single_hash(&run_rsum(&["--tree", "repo"], dir.path()));
    let b3 = extract_single_hash(&run_rsum(&["--tree", "-a", "blake3", "repo"], dir.path()));
    let x3 = extract_single_hash(&run_rsum(&["--tree", "-a", "xxh3", "repo"], dir.path()));
    assert_eq!(sha.len(), 64);
    assert_eq!(b3.len(), 64);
    assert_eq!(x3.len(), 16);
    assert_ne!(sha, b3);

    // --expect succeeds with bare hex and prefixed hex, fails on mismatch
    let ok_bare = run_rsum(&["--tree", "-a", "blake3", "-e", &b3, "repo"], dir.path());
    assert!(ok_bare.status.success());
    let ok_prefixed = run_rsum(
        &["--tree", "-a", "xxh3", "-e", &format!("XXH3:{x3}"), "repo"],
        dir.path(),
    );
    assert!(ok_prefixed.status.success());
    let bad_expect = run_rsum(
        &["--tree", "-a", "xxh3", "-e", "0000000000000000", "repo"],
        dir.path(),
    );
    assert!(!bad_expect.status.success());

    // --gitignore and --exclude affect the tree digest; editing ignored file leaves digest unchanged
    let gi_before = extract_single_hash(&run_rsum(&["--tree", "--gitignore", "repo"], dir.path()));
    assert_ne!(gi_before, sha);
    fs::write(root.join("debug.log"), b"different ignored noise").unwrap();
    let gi_after = extract_single_hash(&run_rsum(&["--tree", "--gitignore", "repo"], dir.path()));
    assert_eq!(gi_before, gi_after);

    let excl_a = extract_single_hash(&run_rsum(
        &["--tree", "--exclude", "*.log", "--exclude", ".git/", "repo"],
        dir.path(),
    ));
    assert_eq!(
        excl_a, gi_after,
        "excluding *.log and .git/ should match --gitignore here"
    );

    // Empty directory has a deterministic non-empty tree digest
    let empty_a = dir.path().join("empty_a");
    let empty_b = dir.path().join("empty_b");
    fs::create_dir(&empty_a).unwrap();
    fs::create_dir(&empty_b).unwrap();
    let h_empty_a = extract_single_hash(&run_rsum(&["--tree", "empty_a"], dir.path()));
    let h_empty_b = extract_single_hash(&run_rsum(&["--tree", "empty_b"], dir.path()));
    assert_eq!(h_empty_a.len(), 64);
    assert_eq!(h_empty_a, h_empty_b);
    assert_ne!(h_empty_a, sha);

    // Single regular file works cleanly as a 1-entry tree
    let single = run_rsum(&["--tree", "--json", "repo/README.md"], dir.path());
    assert!(single.status.success());
    let single_json = String::from_utf8(single.stdout).unwrap();
    assert!(single_json.contains("\"files\":1"), "got: {single_json}");
}

#[test]
fn tree_rejects_incompatible_flags_and_stdin() {
    let dir = TempDir::new("tree_conflicts");
    let root = dir.path().join("d");
    fs::create_dir(&root).unwrap();

    for args in [
        vec!["--tree", "-c", "d"],
        vec!["--tree", "--tag", "d"],
        vec!["--tree", "-z", "d"],
        vec!["--tree", "-b", "d"],
        vec!["--tree", "-t", "d"],
        vec!["--tree", "-"],
        vec!["--tree", "-e", "deadbeef", "d", "d"],
    ] {
        let out = run_rsum(&args, dir.path());
        assert!(!out.status.success(), "expected failure for args {args:?}");
    }
}
