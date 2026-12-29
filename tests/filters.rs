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
        let dir = std::env::temp_dir().join(format!(
            "rsum_filters_{}_{}_{}",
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

fn sorted_output_paths(output: &Output) -> Vec<String> {
    let stdout = String::from_utf8(output.stdout.clone()).expect("utf8 stdout");
    let mut paths: Vec<String> = stdout
        .lines()
        .map(|line| {
            let (_, path) = line.split_once("  ").expect("standard digest line");
            path.to_string()
        })
        .collect();
    paths.sort();
    paths
}

#[test]
fn exclude_and_include_globs_and_precedence() {
    let dir = TempDir::new("include_exclude");
    let root = dir.path().join("proj");
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::create_dir_all(root.join("build")).unwrap();
    fs::write(root.join("Cargo.toml"), b"toml").unwrap();
    fs::write(root.join("README.md"), b"readme").unwrap();
    fs::write(root.join("src/main.rs"), b"main").unwrap();
    fs::write(root.join("src/main_test.rs"), b"test").unwrap();
    fs::write(root.join("src/nested/lib.rs"), b"lib").unwrap();
    fs::write(root.join("src/nested/debug.log"), b"log").unwrap();
    fs::write(root.join("build/out.rs"), b"generated").unwrap();

    // --exclude filters both files and directories
    let excl = run_rsum(
        &["-r", "--exclude", "*.log", "--exclude", "build/", "proj"],
        dir.path(),
    );
    assert!(
        excl.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&excl.stderr)
    );
    assert_eq!(
        sorted_output_paths(&excl),
        vec![
            "proj/Cargo.toml",
            "proj/README.md",
            "proj/src/main.rs",
            "proj/src/main_test.rs",
            "proj/src/nested/lib.rs",
        ]
    );

    // --include restricts output to matching files; --exclude overrides --include
    let incl_excl = run_rsum(
        &[
            "-r",
            "--include",
            "*.rs",
            "--include",
            "Cargo.toml",
            "--exclude",
            "*_test.rs",
            "--exclude",
            "build/",
            "proj",
        ],
        dir.path(),
    );
    assert!(
        incl_excl.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&incl_excl.stderr)
    );
    assert_eq!(
        sorted_output_paths(&incl_excl),
        vec![
            "proj/Cargo.toml",
            "proj/src/main.rs",
            "proj/src/nested/lib.rs",
        ]
    );
}

#[test]
fn max_depth_limits_recursion_precisely() {
    let dir = TempDir::new("max_depth");
    let root = dir.path().join("tree");
    fs::create_dir_all(root.join("lvl1/lvl2/lvl3")).unwrap();
    fs::write(root.join("d1.txt"), b"1").unwrap();
    fs::write(root.join("lvl1/d2.txt"), b"2").unwrap();
    fs::write(root.join("lvl1/lvl2/d3.txt"), b"3").unwrap();
    fs::write(root.join("lvl1/lvl2/lvl3/d4.txt"), b"4").unwrap();

    let d0 = run_rsum(&["-r", "--max-depth", "0", "tree"], dir.path());
    assert!(d0.status.success());
    assert!(sorted_output_paths(&d0).is_empty());

    let d1 = run_rsum(&["-r", "--max-depth", "1", "tree"], dir.path());
    assert!(d1.status.success());
    assert_eq!(sorted_output_paths(&d1), vec!["tree/d1.txt"]);

    let d2 = run_rsum(&["-r", "--max-depth", "2", "tree"], dir.path());
    assert!(d2.status.success());
    assert_eq!(
        sorted_output_paths(&d2),
        vec!["tree/d1.txt", "tree/lvl1/d2.txt"]
    );

    let d3 = run_rsum(&["-r", "--max-depth", "3", "tree"], dir.path());
    assert!(d3.status.success());
    assert_eq!(
        sorted_output_paths(&d3),
        vec!["tree/d1.txt", "tree/lvl1/d2.txt", "tree/lvl1/lvl2/d3.txt"]
    );
}

#[test]
fn gitignore_opt_in_respects_nested_rules_and_skips_git_dir() {
    let dir = TempDir::new("gitignore");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join(".git/objects")).unwrap();
    fs::create_dir_all(repo.join("build")).unwrap();
    fs::create_dir_all(repo.join("sub/deep")).unwrap();

    fs::write(repo.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    fs::write(repo.join(".git/objects/obj"), b"gitobj").unwrap();
    fs::write(
        repo.join(".gitignore"),
        "*.log\nbuild/\n/root_only.txt\n# comment\n",
    )
    .unwrap();
    fs::write(repo.join("root.txt"), b"root").unwrap();
    fs::write(repo.join("root_only.txt"), b"ignored at root").unwrap();
    fs::write(repo.join("top.log"), b"ignored log").unwrap();
    fs::write(repo.join("build/artifact.bin"), b"ignored dir").unwrap();

    fs::write(repo.join("sub/.gitignore"), "!keep.log\n*.tmp\n").unwrap();
    fs::write(repo.join("sub/root_only.txt"), b"not ignored in sub").unwrap();
    fs::write(repo.join("sub/drop.log"), b"ignored").unwrap();
    fs::write(repo.join("sub/keep.log"), b"unignored").unwrap();
    fs::write(repo.join("sub/scratch.tmp"), b"ignored in sub").unwrap();
    fs::write(repo.join("sub/deep/keep.log"), b"unignored deep").unwrap();
    fs::write(repo.join("sub/deep/other.tmp"), b"ignored deep").unwrap();

    // Default -r MUST NOT apply .gitignore and MUST include .git/ and ignored files
    let default_out = run_rsum(&["-r", "repo"], dir.path());
    assert!(default_out.status.success());
    let default_paths = sorted_output_paths(&default_out);
    assert!(default_paths.contains(&"repo/.git/HEAD".to_string()));
    assert!(default_paths.contains(&"repo/top.log".to_string()));
    assert!(default_paths.contains(&"repo/build/artifact.bin".to_string()));
    assert!(default_paths.contains(&"repo/root_only.txt".to_string()));
    assert!(default_paths.contains(&"repo/sub/scratch.tmp".to_string()));

    // With --gitignore: .git/ skipped, root & nested .gitignore rules enforced
    let gi_out = run_rsum(&["-r", "--gitignore", "repo"], dir.path());
    assert!(
        gi_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&gi_out.stderr)
    );
    let gi_paths = sorted_output_paths(&gi_out);
    assert_eq!(
        gi_paths,
        vec![
            "repo/.gitignore",
            "repo/root.txt",
            "repo/sub/.gitignore",
            "repo/sub/deep/keep.log",
            "repo/sub/keep.log",
            "repo/sub/root_only.txt",
        ]
    );
}

#[cfg(unix)]
#[test]
fn follow_symlinks_traverses_targets_and_detects_cycles() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("follow_symlinks");
    let external = dir.path().join("external");
    let root = dir.path().join("root");
    fs::create_dir_all(external.join("ext_dir")).unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();

    fs::write(external.join("ext_file.txt"), b"external file").unwrap();
    fs::write(external.join("ext_dir/inside.txt"), b"inside ext dir").unwrap();
    fs::write(root.join("real.txt"), b"real").unwrap();

    symlink(external.join("ext_file.txt"), root.join("link_file.txt")).unwrap();
    symlink(external.join("ext_dir"), root.join("link_dir")).unwrap();

    // Without -L: symlinks are skipped
    let no_follow = run_rsum(&["-r", "root"], dir.path());
    assert!(no_follow.status.success());
    assert_eq!(sorted_output_paths(&no_follow), vec!["root/real.txt"]);
    assert!(
        String::from_utf8_lossy(&no_follow.stderr).contains("skipped 2 symlinks"),
        "stderr: {}",
        String::from_utf8_lossy(&no_follow.stderr)
    );

    // With -L: both symlinked file and symlinked dir are followed
    let followed = run_rsum(&["-r", "-L", "root"], dir.path());
    assert!(
        followed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&followed.stderr)
    );
    assert_eq!(
        sorted_output_paths(&followed),
        vec![
            "root/link_dir/inside.txt",
            "root/link_file.txt",
            "root/real.txt",
        ]
    );

    // Introduce symlink loops (parent loop + self loop) and verify clean cycle detection
    symlink("..", root.join("sub/parent_loop")).unwrap();
    symlink(".", root.join("sub/self_loop")).unwrap();

    let cyclic = run_rsum(&["-r", "-L", "root"], dir.path());
    assert!(
        !cyclic.status.success(),
        "symlink loop should fail cleanly with non-zero exit"
    );
    let stderr = String::from_utf8_lossy(&cyclic.stderr);
    assert!(
        stderr.contains("symlink loop detected"),
        "expected symlink loop error on stderr, got: {stderr}"
    );
    // Regular and non-cyclic symlinked files are still hashed!
    assert_eq!(
        sorted_output_paths(&cyclic),
        vec![
            "root/link_dir/inside.txt",
            "root/link_file.txt",
            "root/real.txt",
        ]
    );
}

#[test]
fn filter_flags_rejected_in_check_mode() {
    let dir = TempDir::new("check_rejects_filters");
    fs::write(dir.path().join("manifest.txt"), b"").unwrap();

    for args in [
        vec!["-c", "--exclude", "*.log", "manifest.txt"],
        vec!["-c", "--include", "*.rs", "manifest.txt"],
        vec!["-c", "--max-depth", "1", "manifest.txt"],
        vec!["-c", "--gitignore", "manifest.txt"],
        vec!["-c", "-L", "manifest.txt"],
    ] {
        let out = run_rsum(&args, dir.path());
        assert!(
            !out.status.success(),
            "expected failure for args {args:?}, stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}
