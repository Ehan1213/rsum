mod algo;
mod check;
mod filter;
mod format;
mod hash;
mod json;
mod pipeline;
mod progress;
mod style;
mod tree;
mod walk;
use crate::algo::Algorithm;
use crate::check::{CheckOptions, run_check};
use crate::filter::WalkFilter;
use crate::format::{OutputOptions, path_to_bytes, write_digest_line};
use crate::hash::{FileHash, READ_BUFFER};
use crate::json::{JsonHashRecord, JsonMode, JsonTreeRecord, JsonWriter};
use crate::pipeline::{PipelineConfig, run_streaming_pipeline};
use crate::progress::{ProgressGuard, ProgressMode, ProgressTracker};
use crate::style::{ColorMode, Theme};
use crate::tree::{TreeEntry, build_tree_manifest, normalize_rel_path};
use crate::walk::{WalkFail, WalkItem, process_path_filtered, walk_dir_filtered_until};
use clap::{CommandFactory, Parser};
use rayon::prelude::*;
use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const EXAMPLES: &str = "\
Examples:
  rsum file.iso                  Hash a single file
  cat file.iso | rsum            Hash standard input
  rsum -a blake3 -r src/         Recursively hash directories with BLAKE3
  rsum --tree src/               Compute a deterministic Merkle digest for a directory
  rsum -e <HASH> file.iso        Verify a single file against an expected hash
  rsum -c hashes.txt             Verify a checksum manifest in parallel";

#[derive(Parser)]
#[command(version, about, long_about = None, after_help = EXAMPLES)]
struct Cli {
    /// Files or directories to hash (reads stdin when omitted or '-')
    paths: Vec<PathBuf>,

    /// Hash algorithm to use (defaults to sha256; auto-detects --tag manifests in -c)
    #[arg(
        short = 'a',
        long,
        value_enum,
        overrides_with = "algo",
        help_heading = "Hashing"
    )]
    algo: Option<Algorithm>,

    /// Number of worker threads (defaults to available CPU cores)
    #[arg(short = 'j', long, help_heading = "Hashing")]
    threads: Option<usize>,

    /// Compute a single deterministic Merkle-style digest for each directory tree
    #[arg(long, overrides_with = "tree", help_heading = "Hashing")]
    tree: bool,

    /// Recursively walk directories
    #[arg(
        short,
        long,
        overrides_with = "recurse",
        help_heading = "Directory Traversal"
    )]
    recurse: bool,

    /// Exclude files or directories matching glob pattern
    #[arg(long, value_name = "GLOB", help_heading = "Directory Traversal")]
    exclude: Vec<String>,

    /// Only include files matching glob pattern
    #[arg(long, value_name = "GLOB", help_heading = "Directory Traversal")]
    include: Vec<String>,

    /// Maximum directory recursion depth (1 = immediate children)
    #[arg(
        long,
        value_name = "N",
        overrides_with = "max_depth",
        help_heading = "Directory Traversal"
    )]
    max_depth: Option<usize>,

    /// Respect .gitignore files and skip .git/ during recursive walks
    #[arg(
        long,
        overrides_with = "gitignore",
        help_heading = "Directory Traversal"
    )]
    gitignore: bool,

    /// Follow symlinks during recursive traversal (with cycle detection)
    #[arg(
        short = 'L',
        long,
        overrides_with = "follow",
        help_heading = "Directory Traversal"
    )]
    follow: bool,

    /// Print line-by-line details (such as each skipped symlink under -r)
    #[arg(
        short,
        long,
        overrides_with = "verbose",
        help_heading = "Directory Traversal"
    )]
    verbose: bool,

    /// Verify a single input against an expected hex digest (optional '<algo>:' prefix)
    #[arg(short, long, value_name = "HASH", help_heading = "Verification")]
    expect: Option<String>,

    /// Sort output deterministically by path (byte order)
    #[arg(
        short = 'S',
        long,
        overrides_with = "sort",
        help_heading = "Output Formatting"
    )]
    sort: bool,

    /// Emit results as a JSON array
    #[arg(
        long,
        overrides_with_all = ["json", "jsonl"],
        help_heading = "Output Formatting"
    )]
    json: bool,

    /// Emit results as newline-delimited JSON
    #[arg(
        long,
        overrides_with_all = ["json", "jsonl"],
        help_heading = "Output Formatting"
    )]
    jsonl: bool,

    /// Read in binary mode
    #[arg(
        short,
        long,
        overrides_with_all = ["binary", "text"],
        help_heading = "Output Formatting"
    )]
    binary: bool,

    /// Read in text mode (default)
    #[arg(
        short,
        long,
        overrides_with_all = ["binary", "text"],
        help_heading = "Output Formatting"
    )]
    text: bool,

    /// Create a BSD-style checksum
    #[arg(long, overrides_with = "tag", help_heading = "Output Formatting")]
    tag: bool,

    /// End each output line with NUL, not newline, and disable file name escaping
    #[arg(
        short,
        long,
        overrides_with = "zero",
        help_heading = "Output Formatting"
    )]
    zero: bool,

    /// When to use terminal colors (auto disables color when piped or NO_COLOR is set)
    #[arg(
        long,
        value_enum,
        default_value_t = ColorMode::Auto,
        overrides_with = "color",
        help_heading = "Output Formatting"
    )]
    color: ColorMode,

    /// Show live progress on stderr (auto enables on TTY after 250ms)
    #[arg(
        long,
        value_enum,
        default_value_t = ProgressMode::Auto,
        overrides_with = "progress",
        help_heading = "Output Formatting"
    )]
    progress: ProgressMode,

    /// Read checksums from the FILEs and check them in parallel
    #[arg(short, long, overrides_with = "check", help_heading = "Verification")]
    check: bool,

    /// Don't fail or report status for missing files
    #[arg(long, overrides_with = "ignore_missing", help_heading = "Verification")]
    ignore_missing: bool,

    /// Don't print OK for each successfully verified file
    #[arg(long, overrides_with = "quiet", help_heading = "Verification")]
    quiet: bool,

    /// Don't output anything, status code shows success
    #[arg(long, overrides_with = "status", help_heading = "Verification")]
    status: bool,

    /// Exit non-zero for improperly formatted checksum lines
    #[arg(long, overrides_with = "strict", help_heading = "Verification")]
    strict: bool,

    /// Warn about improperly formatted checksum lines
    #[arg(short, long, overrides_with = "warn", help_heading = "Verification")]
    warn: bool,

    /// Print shell completion script to stdout and exit
    #[arg(
        long,
        value_enum,
        value_name = "SHELL",
        help_heading = "Shell Integration"
    )]
    completions: Option<clap_complete::Shell>,
}

enum HashTarget {
    Stdin,
    File(PathBuf),
    Error(WalkFail),
}

fn normalize_expected_hash<'a>(raw: &'a str, algo_tag: &str) -> &'a str {
    let trimmed = raw.trim();
    if let Some((prefix, rest)) = trimmed.split_once(':')
        && prefix.trim().eq_ignore_ascii_case(algo_tag)
    {
        return rest.trim();
    }
    trimmed
}

fn validate_cli(cli: &Cli) -> Result<(), &'static str> {
    let json_enabled = cli.json || cli.jsonl;
    if cli.check {
        if cli.tag {
            return Err("the --tag option is meaningless when verifying checksums");
        }
        if cli.zero {
            return Err("the --zero option is not supported when verifying checksums");
        }
        if cli.binary || cli.text {
            return Err("the --binary and --text options are meaningless when verifying checksums");
        }
        if cli.recurse {
            return Err("the --recurse option is not supported when verifying checksums");
        }
        if cli.expect.is_some() {
            return Err("the --expect option is not supported when verifying checksums");
        }
        if !cli.exclude.is_empty() {
            return Err("the --exclude option is not supported when verifying checksums");
        }
        if !cli.include.is_empty() {
            return Err("the --include option is not supported when verifying checksums");
        }
        if cli.max_depth.is_some() {
            return Err("the --max-depth option is not supported when verifying checksums");
        }
        if cli.gitignore {
            return Err("the --gitignore option is not supported when verifying checksums");
        }
        if cli.follow {
            return Err("the --follow option is not supported when verifying checksums");
        }
        if cli.sort {
            return Err("the --sort option is not supported when verifying checksums");
        }
        if cli.tree {
            return Err("the --tree option is not supported when verifying checksums");
        }
    } else {
        if cli.tag && cli.text {
            return Err("--tag does not support --text mode");
        }
        if json_enabled {
            if cli.tag {
                return Err("--json/--jsonl cannot be combined with --tag");
            }
            if cli.zero {
                return Err("--json/--jsonl cannot be combined with --zero");
            }
            if cli.binary || cli.text {
                return Err("--json/--jsonl cannot be combined with --binary or --text");
            }
        }
        if cli.tree {
            if cli.tag {
                return Err("--tree cannot be combined with --tag");
            }
            if cli.zero {
                return Err("--tree cannot be combined with --zero");
            }
            if cli.binary || cli.text {
                return Err("--tree cannot be combined with --binary or --text");
            }
        }
        if cli.ignore_missing {
            return Err("the --ignore-missing option is meaningful only when verifying checksums");
        }
        if cli.quiet {
            return Err("the --quiet option is meaningful only when verifying checksums");
        }
        if cli.status {
            return Err("the --status option is meaningful only when verifying checksums");
        }
        if cli.strict {
            return Err("the --strict option is meaningful only when verifying checksums");
        }
        if cli.warn {
            return Err("the --warn option is meaningful only when verifying checksums");
        }
    }
    Ok(())
}

fn print_skipped_symlinks(count: usize, skipped_symlinks: &[PathBuf], verbose: bool) {
    if count == 0 {
        return;
    }
    let noun = if count == 1 { "symlink" } else { "symlinks" };
    if verbose {
        eprintln!("rsum: skipped {count} {noun}:");
        for link in skipped_symlinks {
            eprintln!("  {}", link.display());
        }
    } else {
        eprintln!("rsum: skipped {count} {noun} (use -v to list)");
    }
}

fn check_expected_hash(
    actual: &str,
    path: &Path,
    expect: Option<&str>,
    algo_tag: &str,
    stderr_theme: Theme,
) -> bool {
    if let Some(raw_expect) = expect {
        let expected = normalize_expected_hash(raw_expect, algo_tag);
        if !actual.eq_ignore_ascii_case(expected) {
            let label = stderr_theme.paint_red_bold("hash mismatch");
            eprintln!("rsum: {}: {label}", path.display());
            eprintln!("  expected: {expected}");
            eprintln!("  actual:   {actual}");
            return false;
        }
    }
    true
}

struct TreeOutcome {
    root: PathBuf,
    hash: String,
    files: usize,
}

#[allow(clippy::too_many_arguments)]
fn run_tree_mode(
    mut input_paths: Vec<PathBuf>,
    algo: Algorithm,
    filter: &WalkFilter,
    output_opts: OutputOptions,
    json_mode: Option<JsonMode>,
    sort: bool,
    verbose: bool,
    expect: Option<&str>,
    stderr_theme: Theme,
    tracker: Option<&ProgressTracker>,
    progress_guard: ProgressGuard,
) -> ExitCode {
    if expect.is_some() && input_paths.len() != 1 {
        progress_guard.finish();
        eprintln!("rsum: --expect requires exactly 1 input");
        return ExitCode::FAILURE;
    }

    if sort {
        input_paths.sort_by(|a, b| path_to_bytes(a).cmp(&path_to_bytes(b)));
    }

    let algo_tag = algo.tag_name();
    let algo_cli = algo.cli_name();
    let mut failed = false;
    let mut outcomes = Vec::new();
    let mut errors = Vec::new();
    let mut skipped_symlink_count = 0usize;
    let mut skipped_symlinks = Vec::new();

    for root in input_paths {
        if root == Path::new("-") {
            errors.push("rsum: -: --tree does not support standard input".to_string());
            failed = true;
            continue;
        }

        let meta = match std::fs::metadata(&root) {
            Ok(m) => m,
            Err(e) => {
                if let Some(t) = tracker {
                    t.inc_errors(1);
                }
                errors.push(format!("rsum: {}: {e}", root.display()));
                failed = true;
                continue;
            }
        };

        if meta.is_dir() {
            let files: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
            let walk_errors: Mutex<Vec<WalkFail>> = Mutex::new(Vec::new());
            let local_skipped_count = AtomicUsize::new(0);
            let local_skipped: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
            let never_cancel = AtomicBool::new(false);

            walk_dir_filtered_until(&root, filter, &never_cancel, &|item| match item {
                WalkItem::File(p) => files.lock().expect("files mutex poisoned").push(p),
                WalkItem::SkippedSymlink(p) => {
                    local_skipped_count.fetch_add(1, Ordering::Relaxed);
                    if verbose {
                        local_skipped
                            .lock()
                            .expect("skipped mutex poisoned")
                            .push(p);
                    }
                }
                WalkItem::Error(err) => {
                    if let Some(t) = tracker {
                        t.inc_errors(1);
                    }
                    walk_errors
                        .lock()
                        .expect("walk errors mutex poisoned")
                        .push(err);
                }
            });

            skipped_symlink_count += local_skipped_count.into_inner();
            skipped_symlinks.extend(local_skipped.into_inner().expect("skipped mutex poisoned"));

            let walk_errors = walk_errors
                .into_inner()
                .expect("walk errors mutex poisoned");
            let files = files.into_inner().expect("files mutex poisoned");

            let hashed: Vec<(PathBuf, io::Result<String>)> = files
                .into_par_iter()
                .map_init(
                    || vec![0u8; READ_BUFFER],
                    |buf, path| {
                        let hash = algo.hash_file_with_progress(&path, buf, tracker);
                        if let Some(t) = tracker {
                            if hash.is_ok() {
                                t.inc_files(1);
                            } else {
                                t.inc_errors(1);
                            }
                        }
                        (path, hash)
                    },
                )
                .collect();

            let mut root_failed = false;
            for err in walk_errors {
                errors.push(format!("rsum: {}: {}", err.path.display(), err.error));
                root_failed = true;
            }

            let mut entries = Vec::with_capacity(hashed.len());
            for (path, res) in hashed {
                match res {
                    Ok(digest_hex) => entries.push(TreeEntry {
                        rel_path: normalize_rel_path(&root, &path),
                        digest_hex,
                    }),
                    Err(e) => {
                        errors.push(format!("rsum: {}: {e}", path.display()));
                        root_failed = true;
                    }
                }
            }

            if root_failed {
                failed = true;
                continue;
            }

            let file_count = entries.len();
            let manifest = build_tree_manifest(&mut entries);
            match algo.hash_reader(&manifest[..]) {
                Ok(hash) => outcomes.push(TreeOutcome {
                    root,
                    hash,
                    files: file_count,
                }),
                Err(e) => {
                    errors.push(format!("rsum: {}: {e}", root.display()));
                    failed = true;
                }
            }
        } else {
            let mut buf = vec![0u8; READ_BUFFER];
            match algo.hash_file_with_progress(&root, &mut buf, tracker) {
                Ok(digest_hex) => {
                    if let Some(t) = tracker {
                        t.inc_files(1);
                    }
                    let rel_path = match root.parent() {
                        Some(parent) if !parent.as_os_str().is_empty() => {
                            normalize_rel_path(parent, &root)
                        }
                        _ => normalize_rel_path(Path::new(""), &root),
                    };
                    let mut entries = vec![TreeEntry {
                        rel_path,
                        digest_hex,
                    }];
                    let manifest = build_tree_manifest(&mut entries);
                    match algo.hash_reader(&manifest[..]) {
                        Ok(hash) => outcomes.push(TreeOutcome {
                            root,
                            hash,
                            files: 1,
                        }),
                        Err(e) => {
                            errors.push(format!("rsum: {}: {e}", root.display()));
                            failed = true;
                        }
                    }
                }
                Err(e) => {
                    if let Some(t) = tracker {
                        t.inc_errors(1);
                    }
                    errors.push(format!("rsum: {}: {e}", root.display()));
                    failed = true;
                }
            }
        }
    }

    progress_guard.finish();

    for err in &errors {
        eprintln!("{err}");
    }
    if verbose {
        skipped_symlinks.sort();
    }
    print_skipped_symlinks(skipped_symlink_count, &skipped_symlinks, verbose);

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut broken_pipe = false;

    if let Some(mode) = json_mode {
        let mut writer = JsonWriter::new(out, mode);
        for outcome in &outcomes {
            let rec = JsonTreeRecord {
                root: &outcome.root,
                algorithm: algo_cli,
                hash: &outcome.hash,
                files: outcome.files,
            };
            match writer.write_tree_record(&rec) {
                Ok(()) => {
                    if !check_expected_hash(
                        &outcome.hash,
                        &outcome.root,
                        expect,
                        algo_tag,
                        stderr_theme,
                    ) {
                        failed = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    broken_pipe = true;
                    break;
                }
                Err(e) => {
                    eprintln!("rsum: {}: {e}", outcome.root.display());
                    failed = true;
                    break;
                }
            }
        }
        if !broken_pipe {
            match writer.finish() {
                Ok(mut out) => {
                    if let Err(e) = out.flush()
                        && e.kind() != io::ErrorKind::BrokenPipe
                    {
                        eprintln!("rsum: stdout: {e}");
                        failed = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
                Err(e) => {
                    eprintln!("rsum: stdout: {e}");
                    failed = true;
                }
            }
        }
    } else {
        for outcome in &outcomes {
            match write_digest_line(
                &mut out,
                algo_tag,
                &outcome.hash,
                &outcome.root,
                output_opts,
            ) {
                Ok(()) => {
                    if !check_expected_hash(
                        &outcome.hash,
                        &outcome.root,
                        expect,
                        algo_tag,
                        stderr_theme,
                    ) {
                        failed = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    broken_pipe = true;
                    break;
                }
                Err(e) => {
                    eprintln!("rsum: {}: {e}", outcome.root.display());
                    failed = true;
                    break;
                }
            }
        }

        if !broken_pipe
            && let Err(e) = out.flush()
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            eprintln!("rsum: stdout: {e}");
            failed = true;
        }
    }

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if let Some(shell) = cli.completions {
        clap_complete::generate(shell, &mut Cli::command(), "rsum", &mut io::stdout());
        return ExitCode::SUCCESS;
    }

    if let Err(msg) = validate_cli(&cli) {
        eprintln!("rsum: {msg}");
        return ExitCode::FAILURE;
    }

    if let Some(threads) = cli.threads {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build_global()
            .expect("thread pool already initialised");
    }

    let json_mode = if cli.json {
        Some(JsonMode::Array)
    } else if cli.jsonl {
        Some(JsonMode::Lines)
    } else {
        None
    };

    let stdout_theme = Theme::resolve(cli.color, io::stdout().is_terminal());
    let stderr_is_tty = io::stderr().is_terminal();
    let stderr_theme = Theme::resolve(cli.color, stderr_is_tty);

    let input_paths = if cli.paths.is_empty() {
        if io::stdin().is_terminal() {
            eprintln!("rsum: no input files specified");
            eprintln!("usage: rsum [OPTIONS] [PATHS]...");
            eprintln!(
                "Tip: pipe data into rsum, pass '-' to read from stdin, or run 'rsum --help'."
            );
            return ExitCode::FAILURE;
        }
        vec![PathBuf::from("-")]
    } else {
        cli.paths
    };

    if cli.check {
        let (tracker, progress_guard) =
            ProgressGuard::start(cli.progress, stderr_is_tty, cli.status || cli.quiet);
        let active_tracker = progress_guard.is_active().then_some(&tracker);
        let check_opts = CheckOptions {
            ignore_missing: cli.ignore_missing,
            quiet: cli.quiet,
            status: cli.status,
            strict: cli.strict,
            warn: cli.warn,
            stdout_theme,
            stderr_theme,
            json_mode,
        };
        return if run_check(
            &input_paths,
            cli.algo,
            check_opts,
            active_tracker,
            Some(progress_guard),
        ) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    let algo = cli.algo.unwrap_or(Algorithm::Sha256);
    let algo_tag = algo.tag_name();
    let algo_cli = algo.cli_name();

    let output_opts = OutputOptions {
        binary: cli.binary,
        tag: cli.tag,
        zero: cli.zero,
        theme: stdout_theme,
    };

    let filter = WalkFilter::new(
        &cli.include,
        &cli.exclude,
        cli.max_depth,
        cli.follow,
        cli.gitignore,
    );

    let (tracker, progress_guard) = ProgressGuard::start(cli.progress, stderr_is_tty, false);
    let active_tracker = progress_guard.is_active().then_some(&tracker);

    if cli.tree {
        return run_tree_mode(
            input_paths,
            algo,
            &filter,
            output_opts,
            json_mode,
            cli.sort,
            cli.verbose,
            cli.expect.as_deref(),
            stderr_theme,
            active_tracker,
            progress_guard,
        );
    }

    if cli.recurse && cli.expect.is_none() && !cli.sort {
        let summary = run_streaming_pipeline(
            &input_paths,
            PipelineConfig {
                algo,
                output_opts,
                verbose: cli.verbose,
                tracker: active_tracker,
                filter: &filter,
                json_mode,
            },
        );
        progress_guard.finish();
        print_skipped_symlinks(
            summary.skipped_symlink_count,
            &summary.skipped_symlinks,
            cli.verbose,
        );
        return if summary.failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }

    let mut failed = false;
    let mut targets = Vec::new();
    let mut skipped_symlinks = Vec::new();
    let mut valid_target_count = 0usize;

    for path in input_paths {
        if path == Path::new("-") {
            targets.push(HashTarget::Stdin);
            valid_target_count += 1;
            continue;
        }
        for item in process_path_filtered(&path, cli.recurse, &filter) {
            match item {
                WalkItem::File(p) => {
                    targets.push(HashTarget::File(p));
                    valid_target_count += 1;
                }
                WalkItem::SkippedSymlink(p) => skipped_symlinks.push(p),
                WalkItem::Error(error) => {
                    failed = true;
                    if let Some(t) = active_tracker {
                        t.inc_errors(1);
                    }
                    targets.push(HashTarget::Error(error));
                }
            }
        }
    }

    if cli.expect.is_some() && valid_target_count != 1 {
        progress_guard.finish();
        for target in &targets {
            if let HashTarget::Error(error) = target {
                eprintln!("rsum: {}: {}", error.path.display(), error.error);
            }
        }
        if cli.verbose {
            skipped_symlinks.sort();
        }
        print_skipped_symlinks(skipped_symlinks.len(), &skipped_symlinks, cli.verbose);
        eprintln!("rsum: --expect requires exactly 1 input");
        return ExitCode::FAILURE;
    }

    let total = targets.len();
    let mut stdin_indices = Vec::new();
    let mut file_entries = Vec::new();
    let mut walk_error_entries = Vec::new();
    for (idx, target) in targets.into_iter().enumerate() {
        match target {
            HashTarget::Stdin => stdin_indices.push(idx),
            HashTarget::File(path) => file_entries.push((idx, path)),
            HashTarget::Error(err) => walk_error_entries.push((
                idx,
                FileHash {
                    hash: Err(err.error),
                    path: err.path,
                },
            )),
        }
    }

    let (stdin_results, file_results) = rayon::join(
        || {
            if stdin_indices.is_empty() {
                return Vec::new();
            }
            let stdin = io::stdin();
            let mut lock = stdin.lock();
            stdin_indices
                .into_iter()
                .map(|idx| {
                    let hash = algo.hash_reader_with_progress(&mut lock, active_tracker);
                    if let Some(t) = active_tracker {
                        if hash.is_ok() {
                            t.inc_files(1);
                        } else {
                            t.inc_errors(1);
                        }
                    }
                    (
                        idx,
                        FileHash {
                            hash,
                            path: PathBuf::from("-"),
                        },
                    )
                })
                .collect::<Vec<_>>()
        },
        || {
            file_entries
                .into_par_iter()
                .map_init(
                    || vec![0u8; READ_BUFFER],
                    |buf, (idx, path)| {
                        let hash = algo.hash_file_with_progress(&path, buf, active_tracker);
                        if let Some(t) = active_tracker {
                            if hash.is_ok() {
                                t.inc_files(1);
                            } else {
                                t.inc_errors(1);
                            }
                        }
                        (idx, FileHash { hash, path })
                    },
                )
                .collect::<Vec<_>>()
        },
    );

    progress_guard.finish();

    if cli.verbose {
        skipped_symlinks.sort();
    }
    print_skipped_symlinks(skipped_symlinks.len(), &skipped_symlinks, cli.verbose);

    let mut slots: Vec<Option<FileHash>> = (0..total).map(|_| None).collect();
    for (idx, item) in stdin_results
        .into_iter()
        .chain(file_results)
        .chain(walk_error_entries)
    {
        slots[idx] = Some(item);
    }
    let mut hash_list: Vec<FileHash> = slots.into_iter().flatten().collect();

    if cli.sort {
        hash_list.sort_by(|a, b| path_to_bytes(&a.path).cmp(&path_to_bytes(&b.path)));
    }

    failed |= hash_list.iter().any(|r| r.hash.is_err());

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut broken_pipe = false;

    if let Some(mode) = json_mode {
        let mut writer = JsonWriter::new(out, mode);
        for hash in &hash_list {
            let write_res = match &hash.hash {
                Ok(h) => {
                    let res = writer.write_hash_record(&JsonHashRecord {
                        path: &hash.path,
                        algorithm: algo_cli,
                        hash: Some(h),
                        error: None,
                    });
                    if res.is_ok()
                        && !check_expected_hash(
                            h,
                            &hash.path,
                            cli.expect.as_deref(),
                            algo_tag,
                            stderr_theme,
                        )
                    {
                        failed = true;
                    }
                    res
                }
                Err(e) => {
                    let err_str = e.to_string();
                    writer.write_hash_record(&JsonHashRecord {
                        path: &hash.path,
                        algorithm: algo_cli,
                        hash: None,
                        error: Some(&err_str),
                    })
                }
            };
            match write_res {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    broken_pipe = true;
                    break;
                }
                Err(e) => {
                    eprintln!("rsum: {}: {e}", hash.path.display());
                    failed = true;
                    break;
                }
            }
        }
        if !broken_pipe {
            match writer.finish() {
                Ok(mut out) => {
                    if let Err(e) = out.flush()
                        && e.kind() != io::ErrorKind::BrokenPipe
                    {
                        eprintln!("rsum: stdout: {e}");
                        failed = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
                Err(e) => {
                    eprintln!("rsum: stdout: {e}");
                    failed = true;
                }
            }
        }
    } else {
        for hash in &hash_list {
            match &hash.hash {
                Ok(h) => match write_digest_line(&mut out, algo_tag, h, &hash.path, output_opts) {
                    Ok(_) => {
                        if !check_expected_hash(
                            h,
                            &hash.path,
                            cli.expect.as_deref(),
                            algo_tag,
                            stderr_theme,
                        ) {
                            failed = true;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                        broken_pipe = true;
                        break;
                    }
                    Err(e) => {
                        eprintln!("rsum: {}: {e}", hash.path.display());
                        failed = true;
                        break;
                    }
                },
                Err(e) => eprintln!("rsum: {}: {e}", hash.path.display()),
            }
        }

        if !broken_pipe
            && let Err(e) = out.flush()
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            eprintln!("rsum: stdout: {e}");
            failed = true;
        }
    }

    if failed {
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_expected_trims_and_strips_algo_prefix() {
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(normalize_expected_hash(h, "SHA256"), h);
        assert_eq!(normalize_expected_hash(&format!("  {h}\n"), "SHA256"), h);
        assert_eq!(normalize_expected_hash(&format!("sha256:{h}"), "SHA256"), h);
        assert_eq!(
            normalize_expected_hash(&format!("  SHA256: {h}  "), "SHA256"),
            h
        );
        let b3 = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";
        assert_eq!(
            normalize_expected_hash(&format!("blake3:{b3}"), "BLAKE3"),
            b3
        );
        let x3 = "78af5f94892f3950";
        assert_eq!(normalize_expected_hash(&format!("XXH3: {x3}"), "XXH3"), x3);
    }
}
