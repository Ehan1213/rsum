use crate::algo::Algorithm;
use crate::filter::WalkFilter;
use crate::format::{OutputOptions, write_digest_line};
use crate::hash::READ_BUFFER;
use crate::json::{JsonHashRecord, JsonMode, JsonWriter};
use crate::progress::ProgressTracker;
use crate::walk::{WalkFail, WalkItem, walk_dir_batched_until};
use rayon::prelude::*;
use std::cell::Cell;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const OUT_BATCH_BYTES: usize = 32 * 1024;
const STDOUT_BUF_CAP: usize = 64 * 1024;

thread_local! {
    static THREAD_READ_BUF: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
    static THREAD_OUT_BUF: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
}

fn take_read_buf() -> Vec<u8> {
    let mut buf = THREAD_READ_BUF.with(Cell::take);
    if buf.len() != READ_BUFFER {
        buf.resize(READ_BUFFER, 0);
    }
    buf
}

fn put_read_buf(buf: Vec<u8>) {
    THREAD_READ_BUF.with(|cell| cell.set(buf));
}

fn take_out_buf() -> Vec<u8> {
    let mut buf = THREAD_OUT_BUF.with(Cell::take);
    buf.clear();
    if buf.capacity() < OUT_BATCH_BYTES {
        buf.reserve(OUT_BATCH_BYTES - buf.capacity());
    }
    buf
}

fn put_out_buf(mut buf: Vec<u8>) {
    buf.clear();
    THREAD_OUT_BUF.with(|cell| cell.set(buf));
}

pub struct PipelineConfig<'a> {
    pub algo: Algorithm,
    pub output_opts: OutputOptions,
    pub verbose: bool,
    pub tracker: Option<&'a ProgressTracker>,
    pub filter: &'a WalkFilter,
    pub json_mode: Option<JsonMode>,
}

#[derive(Debug, Default)]
pub struct PipelineSummary {
    pub failed: bool,
    pub skipped_symlink_count: usize,
    pub skipped_symlinks: Vec<PathBuf>,
}

enum SinkWriter<W: Write> {
    Text(BufWriter<W>),
    Json(JsonWriter<BufWriter<W>>),
}

struct StreamSink<W: Write> {
    writer: SinkWriter<W>,
    failed: bool,
    broken_pipe: bool,
    stdout_failed: bool,
}

impl<W: Write> StreamSink<W> {
    fn new(out: W, json_mode: Option<JsonMode>) -> Self {
        let buf_out = BufWriter::with_capacity(STDOUT_BUF_CAP, out);
        let writer = match json_mode {
            Some(mode) => SinkWriter::Json(JsonWriter::new(buf_out, mode)),
            None => SinkWriter::Text(buf_out),
        };
        Self {
            writer,
            failed: false,
            broken_pipe: false,
            stdout_failed: false,
        }
    }

    fn handle_write_err(&mut self, err: io::Error, cancel: &AtomicBool) {
        if err.kind() == io::ErrorKind::BrokenPipe {
            self.broken_pipe = true;
            cancel.store(true, Ordering::Relaxed);
        } else {
            eprintln!("rsum: stdout: {err}");
            self.failed = true;
            self.stdout_failed = true;
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn write_raw_chunk(&mut self, bytes: &[u8], cancel: &AtomicBool) {
        if bytes.is_empty() || self.broken_pipe || self.stdout_failed {
            return;
        }
        let res = match &mut self.writer {
            SinkWriter::Text(out) => out.write_all(bytes),
            SinkWriter::Json(jw) => jw.write_raw_bytes(bytes),
        };
        if let Err(err) = res {
            self.handle_write_err(err, cancel);
        }
    }

    fn write_json_hash(&mut self, rec: &JsonHashRecord<'_>, cancel: &AtomicBool) {
        if self.broken_pipe || self.stdout_failed {
            return;
        }
        if let SinkWriter::Json(jw) = &mut self.writer
            && let Err(err) = jw.write_hash_record(rec)
        {
            self.handle_write_err(err, cancel);
        }
    }

    fn record_error(
        &mut self,
        path: &Path,
        algo_cli: &str,
        error: &io::Error,
        cancel: &AtomicBool,
    ) {
        self.failed = true;
        match &mut self.writer {
            SinkWriter::Text(_) => {
                eprintln!("rsum: {}: {error}", path.display());
            }
            SinkWriter::Json(jw) => {
                if self.broken_pipe || self.stdout_failed {
                    return;
                }
                let err_str = error.to_string();
                if let Err(e) = jw.write_hash_record(&JsonHashRecord {
                    path,
                    algorithm: algo_cli,
                    hash: None,
                    error: Some(&err_str),
                }) {
                    self.handle_write_err(e, cancel);
                }
            }
        }
    }

    fn finish(mut self) -> bool {
        if !self.broken_pipe && !self.stdout_failed {
            let mut out = match self.writer {
                SinkWriter::Text(out) => out,
                SinkWriter::Json(jw) => match jw.finish() {
                    Ok(out) => out,
                    Err(e) => {
                        if e.kind() != io::ErrorKind::BrokenPipe {
                            eprintln!("rsum: stdout: {e}");
                            self.failed = true;
                        }
                        return self.failed;
                    }
                },
            };
            if let Err(e) = out.flush()
                && e.kind() != io::ErrorKind::BrokenPipe
            {
                eprintln!("rsum: stdout: {e}");
                self.failed = true;
            }
        }
        self.failed
    }
}

struct WorkerBuf<'a, W: Write + Send> {
    read_buf: Vec<u8>,
    out_buf: Vec<u8>,
    sink: &'a Mutex<StreamSink<W>>,
    cancel: &'a AtomicBool,
}

impl<'a, W: Write + Send> WorkerBuf<'a, W> {
    fn new(sink: &'a Mutex<StreamSink<W>>, cancel: &'a AtomicBool) -> Self {
        Self {
            read_buf: take_read_buf(),
            out_buf: take_out_buf(),
            sink,
            cancel,
        }
    }

    fn flush_local(&mut self) {
        if self.out_buf.is_empty() || self.cancel.load(Ordering::Relaxed) {
            self.out_buf.clear();
            return;
        }
        let mut sink = self.sink.lock().expect("pipeline sink mutex poisoned");
        sink.write_raw_chunk(&self.out_buf, self.cancel);
        self.out_buf.clear();
    }

    fn hash_file(&mut self, path: &Path, cfg: &PipelineConfig<'_>) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        let algo = cfg.algo;
        let algo_tag = algo.tag_name();
        let algo_cli = algo.cli_name();
        let output_opts = cfg.output_opts;
        let json_mode = cfg.json_mode;
        let tracker = cfg.tracker;
        match algo.hash_file_digest_with_progress(path, &mut self.read_buf, tracker) {
            Ok(digest) => {
                if let Some(t) = tracker {
                    t.inc_files(1);
                }
                match json_mode {
                    None => {
                        let _ = write_digest_line(
                            &mut self.out_buf,
                            algo_tag,
                            digest.as_str(),
                            path,
                            output_opts,
                        );
                        if self.out_buf.len() >= OUT_BATCH_BYTES {
                            self.flush_local();
                        }
                    }
                    Some(JsonMode::Lines) => {
                        let mut jw = JsonWriter::new(&mut self.out_buf, JsonMode::Lines);
                        let _ = jw.write_hash_record(&JsonHashRecord {
                            path,
                            algorithm: algo_cli,
                            hash: Some(digest.as_str()),
                            error: None,
                        });
                        if self.out_buf.len() >= OUT_BATCH_BYTES {
                            self.flush_local();
                        }
                    }
                    Some(JsonMode::Array) => {
                        let mut sink = self.sink.lock().expect("pipeline sink mutex poisoned");
                        sink.write_json_hash(
                            &JsonHashRecord {
                                path,
                                algorithm: algo_cli,
                                hash: Some(digest.as_str()),
                                error: None,
                            },
                            self.cancel,
                        );
                    }
                }
            }
            Err(err) => {
                if let Some(t) = tracker {
                    t.inc_errors(1);
                }
                let mut sink = self.sink.lock().expect("pipeline sink mutex poisoned");
                sink.record_error(path, algo_cli, &err, self.cancel);
            }
        }
    }
}

impl<W: Write + Send> Drop for WorkerBuf<'_, W> {
    fn drop(&mut self) {
        self.flush_local();
        put_read_buf(std::mem::take(&mut self.read_buf));
        put_out_buf(std::mem::take(&mut self.out_buf));
    }
}

pub fn run_streaming_pipeline(
    input_paths: &[PathBuf],
    config: PipelineConfig<'_>,
) -> PipelineSummary {
    run_streaming_pipeline_with(input_paths, config, io::stdout)
}

pub fn run_streaming_pipeline_with<W, F>(
    input_paths: &[PathBuf],
    config: PipelineConfig<'_>,
    make_writer: F,
) -> PipelineSummary
where
    W: Write + Send,
    F: FnOnce() -> W,
{
    let algo = config.algo;
    let algo_tag = algo.tag_name();
    let algo_cli = algo.cli_name();
    let output_opts = config.output_opts;
    let verbose = config.verbose;
    let tracker = config.tracker;
    let filter = config.filter;
    let json_mode = config.json_mode;

    let cancel = AtomicBool::new(false);
    let skipped_symlink_count = AtomicUsize::new(0);
    let skipped_symlinks: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let sink = Mutex::new(StreamSink::new(make_writer(), json_mode));

    let handle_files = |files: Vec<PathBuf>| {
        if cancel.load(Ordering::Relaxed) || files.is_empty() {
            return;
        }
        if files.len() <= 2 {
            let mut wb = WorkerBuf::new(&sink, &cancel);
            for path in files {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                wb.hash_file(&path, &config);
            }
        } else {
            files.into_par_iter().for_each_init(
                || WorkerBuf::new(&sink, &cancel),
                |wb, path| {
                    wb.hash_file(&path, &config);
                },
            );
        }
    };

    let handle_other = |item: WalkItem| {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        match item {
            WalkItem::File(path) => handle_files(vec![path]),
            WalkItem::SkippedSymlink(path) => {
                skipped_symlink_count.fetch_add(1, Ordering::Relaxed);
                if verbose {
                    skipped_symlinks
                        .lock()
                        .expect("skipped symlinks mutex poisoned")
                        .push(path);
                }
            }
            WalkItem::Error(walk_fail) => {
                if let Some(t) = tracker {
                    t.inc_errors(1);
                }
                let mut s = sink.lock().expect("pipeline sink mutex poisoned");
                s.record_error(&walk_fail.path, algo_cli, &walk_fail.error, &cancel);
            }
        }
    };

    for path in input_paths {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if path == Path::new("-") {
            let stdin = io::stdin();
            let mut lock = stdin.lock();
            let res = algo.hash_reader_with_progress(&mut lock, tracker);
            let dash = Path::new("-");
            match res {
                Ok(h) => {
                    if let Some(t) = tracker {
                        t.inc_files(1);
                    }
                    let mut s = sink.lock().expect("pipeline sink mutex poisoned");
                    match json_mode {
                        None => {
                            let mut tmp = Vec::with_capacity(128);
                            let _ = write_digest_line(&mut tmp, algo_tag, &h, dash, output_opts);
                            s.write_raw_chunk(&tmp, &cancel);
                        }
                        Some(_) => {
                            s.write_json_hash(
                                &JsonHashRecord {
                                    path: dash,
                                    algorithm: algo_cli,
                                    hash: Some(&h),
                                    error: None,
                                },
                                &cancel,
                            );
                        }
                    }
                }
                Err(err) => {
                    if let Some(t) = tracker {
                        t.inc_errors(1);
                    }
                    let mut s = sink.lock().expect("pipeline sink mutex poisoned");
                    s.record_error(dash, algo_cli, &err, &cancel);
                }
            }
            continue;
        }
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => {
                walk_dir_batched_until(path, filter, &cancel, &handle_files, &handle_other);
            }
            Ok(_) => {
                handle_files(vec![path.clone()]);
            }
            Err(error) => {
                handle_other(WalkItem::Error(WalkFail {
                    error,
                    path: path.clone(),
                }));
            }
        }
    }

    let failed = sink
        .into_inner()
        .expect("pipeline sink mutex poisoned")
        .finish();

    let mut skipped_list = skipped_symlinks
        .into_inner()
        .expect("skipped symlinks mutex poisoned");
    skipped_list.sort();

    PipelineSummary {
        failed,
        skipped_symlink_count: skipped_symlink_count.into_inner(),
        skipped_symlinks: skipped_list,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Theme;
    use std::fs;
    use std::sync::atomic::AtomicU64;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rsum_pipeline_test_{}_{}_{}",
                label,
                std::process::id(),
                id
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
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

    #[test]
    fn streaming_output_matches_sorted_expected_hashes_and_updates_progress() {
        let dir = TempDir::new("matches_expected");
        let sub = dir.path().join("nested");
        fs::create_dir_all(&sub).unwrap();

        let files = [
            (dir.path().join("a.txt"), b"alpha".as_slice()),
            (dir.path().join("b.txt"), b"beta".as_slice()),
            (sub.join("c.txt"), b"gamma".as_slice()),
            (sub.join("empty.txt"), b"".as_slice()),
        ];

        let output_opts = OutputOptions {
            binary: false,
            tag: false,
            zero: false,
            theme: Theme::plain(),
        };
        let mut expected_lines = Vec::new();
        let mut expected_bytes = 0u64;
        for (path, data) in &files {
            fs::write(path, data).unwrap();
            let digest = Algorithm::Sha256.hash_reader(*data).unwrap();
            let mut line = Vec::new();
            write_digest_line(&mut line, "SHA256", &digest, path, output_opts).unwrap();
            expected_lines.push(String::from_utf8(line).unwrap().trim_end().to_string());
            expected_bytes += data.len() as u64;
        }
        expected_lines.sort();

        let default_filter = WalkFilter::default();
        let tracker = ProgressTracker::default();
        let mut output = Vec::new();
        let summary = run_streaming_pipeline_with(
            &[dir.path().to_path_buf()],
            PipelineConfig {
                algo: Algorithm::Sha256,
                output_opts,
                verbose: false,
                tracker: Some(&tracker),
                filter: &default_filter,
                json_mode: None,
            },
            || &mut output,
        );

        assert!(!summary.failed);
        assert_eq!(summary.skipped_symlink_count, 0);
        assert!(summary.skipped_symlinks.is_empty());

        let mut actual_lines: Vec<String> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        actual_lines.sort();
        assert_eq!(actual_lines, expected_lines);

        let snap = tracker.snapshot();
        assert_eq!(snap.files, files.len() as u64);
        assert_eq!(snap.bytes, expected_bytes);
        assert_eq!(snap.errors, 0);
    }

    #[cfg(unix)]
    #[test]
    fn collects_skipped_symlinks_only_storing_paths_when_verbose() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("symlinks");
        let real = dir.path().join("real.txt");
        fs::write(&real, b"hello").unwrap();
        let link1 = dir.path().join("link1.txt");
        let link2 = dir.path().join("link2.txt");
        symlink(&real, &link1).unwrap();
        symlink(&real, &link2).unwrap();

        // Non-verbose: counts symlinks without storing PathBufs
        let default_filter = WalkFilter::default();
        let mut out_quiet = Vec::new();
        let quiet_summary = run_streaming_pipeline_with(
            &[dir.path().to_path_buf()],
            PipelineConfig {
                algo: Algorithm::Sha256,
                output_opts: OutputOptions::default(),
                verbose: false,
                tracker: None,
                filter: &default_filter,
                json_mode: None,
            },
            || &mut out_quiet,
        );
        assert!(!quiet_summary.failed);
        assert_eq!(quiet_summary.skipped_symlink_count, 2);
        assert!(quiet_summary.skipped_symlinks.is_empty());
        assert_eq!(String::from_utf8(out_quiet).unwrap().lines().count(), 1);

        // Verbose: stores sorted symlink paths
        let mut out_verbose = Vec::new();
        let verbose_summary = run_streaming_pipeline_with(
            &[dir.path().to_path_buf()],
            PipelineConfig {
                algo: Algorithm::Sha256,
                output_opts: OutputOptions::default(),
                verbose: true,
                tracker: None,
                filter: &default_filter,
                json_mode: None,
            },
            || &mut out_verbose,
        );
        assert!(!verbose_summary.failed);
        assert_eq!(verbose_summary.skipped_symlink_count, 2);
        let mut expected_links = vec![link1, link2];
        expected_links.sort();
        assert_eq!(verbose_summary.skipped_symlinks, expected_links);
    }

    #[test]
    fn stops_quietly_on_broken_pipe() {
        struct BrokenPipeWriter {
            fail_after_writes: usize,
            writes: usize,
        }

        impl Write for BrokenPipeWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if self.writes >= self.fail_after_writes {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"));
                }
                self.writes += 1;
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                if self.writes >= self.fail_after_writes {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"));
                }
                Ok(())
            }
        }

        let dir = TempDir::new("broken_pipe");
        for i in 0..200 {
            fs::write(dir.path().join(format!("f_{i:03}.txt")), b"payload").unwrap();
        }

        let default_filter = WalkFilter::default();
        let mut writer = BrokenPipeWriter {
            fail_after_writes: 0,
            writes: 0,
        };
        let summary = run_streaming_pipeline_with(
            &[dir.path().to_path_buf()],
            PipelineConfig {
                algo: Algorithm::Sha256,
                output_opts: OutputOptions::default(),
                verbose: false,
                tracker: None,
                filter: &default_filter,
                json_mode: None,
            },
            || &mut writer,
        );
        assert!(
            !summary.failed,
            "BrokenPipe should stop quietly without marking failed"
        );
    }
}
