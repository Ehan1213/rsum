use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const CLEAR_LINE: &str = "\r\x1b[2K";
const DEBOUNCE_DELAY: Duration = Duration::from_millis(250);
const DEBOUNCE_POLL_INTERVAL: Duration = Duration::from_millis(25);
const RENDER_INTERVAL: Duration = Duration::from_millis(80);
const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ProgressMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgressSnapshot {
    pub files: u64,
    pub bytes: u64,
    pub errors: u64,
}

#[derive(Debug, Default)]
struct ProgressState {
    files: AtomicU64,
    bytes: AtomicU64,
    errors: AtomicU64,
    done: AtomicBool,
}

#[derive(Clone, Debug, Default)]
pub struct ProgressTracker {
    state: Arc<ProgressState>,
}

impl ProgressTracker {
    pub fn inc_files(&self, n: u64) {
        self.state.files.fetch_add(n, Ordering::Relaxed);
    }

    pub fn add_bytes(&self, n: u64) {
        self.state.bytes.fetch_add(n, Ordering::Relaxed);
    }

    pub fn inc_errors(&self, n: u64) {
        self.state.errors.fetch_add(n, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        ProgressSnapshot {
            files: self.state.files.load(Ordering::Relaxed),
            bytes: self.state.bytes.load(Ordering::Relaxed),
            errors: self.state.errors.load(Ordering::Relaxed),
        }
    }

    fn is_done(&self) -> bool {
        self.state.done.load(Ordering::Acquire)
    }

    fn mark_done(&self) {
        self.state.done.store(true, Ordering::Release);
    }
}

pub struct ProgressGuard {
    tracker: ProgressTracker,
    handle: Option<JoinHandle<bool>>,
}

impl ProgressGuard {
    pub fn start(
        mode: ProgressMode,
        stderr_is_tty: bool,
        suppressed: bool,
    ) -> (ProgressTracker, Self) {
        let tracker = ProgressTracker::default();
        let active = should_enable_progress(mode, stderr_is_tty, suppressed);

        let handle = if active {
            let bg_tracker = tracker.clone();
            thread::Builder::new()
                .name("rsum-progress".to_string())
                .spawn(move || {
                    run_ticker(
                        &bg_tracker,
                        DEBOUNCE_DELAY,
                        DEBOUNCE_POLL_INTERVAL,
                        RENDER_INTERVAL,
                        |line| {
                            let mut stderr = io::stderr().lock();
                            write!(stderr, "{CLEAR_LINE}{line}")?;
                            stderr.flush()
                        },
                    )
                })
                .ok()
        } else {
            None
        };

        let guard = Self {
            tracker: tracker.clone(),
            handle,
        };
        (tracker, guard)
    }

    #[allow(dead_code)]
    pub fn is_active(&self) -> bool {
        self.handle.is_some()
    }

    pub fn finish(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.tracker.mark_done();
            handle.thread().unpark();
            if let Ok(true) = handle.join() {
                let mut stderr = io::stderr().lock();
                let _ = stderr.write_all(CLEAR_LINE.as_bytes());
                let _ = stderr.flush();
            }
        }
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn should_enable_progress(mode: ProgressMode, stderr_is_tty: bool, suppressed: bool) -> bool {
    mode == ProgressMode::Always || (mode == ProgressMode::Auto && stderr_is_tty && !suppressed)
}

fn run_ticker(
    tracker: &ProgressTracker,
    debounce: Duration,
    poll_interval: Duration,
    render_interval: Duration,
    mut write_line: impl FnMut(&str) -> io::Result<()>,
) -> bool {
    let started = Instant::now();

    while !tracker.is_done() {
        let elapsed = started.elapsed();
        if elapsed >= debounce {
            break;
        }
        let remaining = debounce - elapsed;
        thread::park_timeout(remaining.min(poll_interval));
    }

    if tracker.is_done() {
        return false;
    }

    let mut drawn = false;
    loop {
        let line = format_progress_line(tracker.snapshot(), started.elapsed());
        if write_line(&line).is_err() {
            break;
        }
        drawn = true;

        if tracker.is_done() {
            break;
        }

        let next_tick = Instant::now() + render_interval;
        while !tracker.is_done() {
            let now = Instant::now();
            if now >= next_tick {
                break;
            }
            thread::park_timeout((next_tick - now).min(poll_interval));
        }

        if tracker.is_done() {
            break;
        }
    }

    drawn
}

fn format_size_f64(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0 B".to_string();
    }
    if value < 1024.0 {
        return format!("{} B", value as u64);
    }
    let mut scaled = value;
    let mut unit_idx = 0;
    while scaled >= 1024.0 && unit_idx < UNITS.len() - 1 {
        scaled /= 1024.0;
        unit_idx += 1;
    }
    format!("{scaled:.1} {}", UNITS[unit_idx])
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    format_size_f64(bytes as f64)
}

pub fn format_rate(bytes: u64, elapsed: Duration) -> String {
    let secs = elapsed.as_secs_f64();
    if bytes == 0 || secs <= 0.0 {
        return "0 B/s".to_string();
    }
    format!("{}/s", format_size_f64(bytes as f64 / secs))
}

fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs_f64();
    if secs < 59.95 {
        return format!("{secs:.1}s");
    }
    let total_secs = (secs + 0.05) as u64;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m {seconds:02}s")
    } else {
        format!("{minutes}m {seconds:02}s")
    }
}

pub fn format_progress_line(snap: ProgressSnapshot, elapsed: Duration) -> String {
    let file_word = if snap.files == 1 { "file" } else { "files" };
    let bytes = format_bytes(snap.bytes);
    let rate = format_rate(snap.bytes, elapsed);
    let elapsed_str = format_elapsed(elapsed);
    if snap.errors > 0 {
        let error_word = if snap.errors == 1 { "error" } else { "errors" };
        format!(
            "{} {file_word} | {bytes} ({rate}) | {elapsed_str} | {} {error_word}",
            snap.files, snap.errors
        )
    } else {
        format!(
            "{} {file_word} | {bytes} ({rate}) | {elapsed_str}",
            snap.files
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn default_progress_mode_is_auto() {
        assert_eq!(ProgressMode::default(), ProgressMode::Auto);
    }

    #[test]
    fn progress_mode_value_enum_variants() {
        use clap::ValueEnum;
        let names: Vec<_> = ProgressMode::value_variants()
            .iter()
            .filter_map(|v| v.to_possible_value())
            .map(|v| v.get_name().to_string())
            .collect();
        assert_eq!(names, vec!["auto", "always", "never"]);
    }

    #[test]
    fn activation_rules_follow_mode_tty_and_suppressed() {
        assert!(should_enable_progress(ProgressMode::Always, false, false));
        assert!(should_enable_progress(ProgressMode::Always, false, true));
        assert!(should_enable_progress(ProgressMode::Always, true, false));
        assert!(should_enable_progress(ProgressMode::Always, true, true));

        assert!(should_enable_progress(ProgressMode::Auto, true, false));
        assert!(!should_enable_progress(ProgressMode::Auto, true, true));
        assert!(!should_enable_progress(ProgressMode::Auto, false, false));
        assert!(!should_enable_progress(ProgressMode::Auto, false, true));

        assert!(!should_enable_progress(ProgressMode::Never, true, false));
        assert!(!should_enable_progress(ProgressMode::Never, true, true));
        assert!(!should_enable_progress(ProgressMode::Never, false, false));
        assert!(!should_enable_progress(ProgressMode::Never, false, true));
    }

    #[test]
    fn format_bytes_covers_all_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1), "1 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes(5 * 1024 * 1024 / 2), "2.5 MiB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0 GiB");
        assert_eq!(format_bytes(1024_u64.pow(4)), "1.0 TiB");
        assert_eq!(format_bytes(3 * 1024_u64.pow(4)), "3.0 TiB");
    }

    #[test]
    fn format_rate_handles_zero_and_scaled_throughputs() {
        assert_eq!(format_rate(0, Duration::ZERO), "0 B/s");
        assert_eq!(format_rate(1024, Duration::ZERO), "0 B/s");
        assert_eq!(format_rate(0, Duration::from_secs(2)), "0 B/s");
        assert_eq!(format_rate(512, Duration::from_secs(1)), "512 B/s");
        assert_eq!(format_rate(2048, Duration::from_secs(2)), "1.0 KiB/s");
        assert_eq!(
            format_rate(1024 * 1024, Duration::from_millis(500)),
            "2.0 MiB/s"
        );
        assert_eq!(
            format_rate(1024 * 1024 * 1024, Duration::from_secs(1)),
            "1.0 GiB/s"
        );
        assert_eq!(
            format_rate(1024_u64.pow(4), Duration::from_secs(1)),
            "1.0 TiB/s"
        );
    }

    #[test]
    fn format_progress_line_with_and_without_errors() {
        let empty = ProgressSnapshot::default();
        assert_eq!(
            format_progress_line(empty, Duration::ZERO),
            "0 files | 0 B (0 B/s) | 0.0s"
        );

        let single = ProgressSnapshot {
            files: 1,
            bytes: 1024,
            errors: 0,
        };
        assert_eq!(
            format_progress_line(single, Duration::from_secs(1)),
            "1 file | 1.0 KiB (1.0 KiB/s) | 1.0s"
        );

        let with_one_err = ProgressSnapshot {
            files: 42,
            bytes: 100 * 1024 * 1024,
            errors: 1,
        };
        assert_eq!(
            format_progress_line(with_one_err, Duration::from_secs(2)),
            "42 files | 100.0 MiB (50.0 MiB/s) | 2.0s | 1 error"
        );

        let with_many_errs = ProgressSnapshot {
            files: 10,
            bytes: 2048,
            errors: 3,
        };
        assert_eq!(
            format_progress_line(with_many_errs, Duration::from_secs(65)),
            "10 files | 2.0 KiB (31 B/s) | 1m 05s | 3 errors"
        );

        let long_run = ProgressSnapshot {
            files: 5,
            bytes: 3661 * 1024,
            errors: 0,
        };
        assert_eq!(
            format_progress_line(long_run, Duration::from_secs(3661)),
            "5 files | 3.6 MiB (1.0 KiB/s) | 1h 01m 01s"
        );
    }

    #[test]
    fn tracker_atomic_increments_across_clones_and_threads() {
        let tracker = ProgressTracker::default();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let t = tracker.clone();
                thread::spawn(move || {
                    for _ in 0..100 {
                        t.inc_files(1);
                        t.add_bytes(256);
                        t.inc_errors(1);
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(
            tracker.snapshot(),
            ProgressSnapshot {
                files: 400,
                bytes: 400 * 256,
                errors: 400,
            }
        );
    }

    #[test]
    fn inactive_guard_does_not_spawn_thread_and_finish_is_noop() {
        for (mode, is_tty, suppressed) in [
            (ProgressMode::Never, true, false),
            (ProgressMode::Never, false, false),
            (ProgressMode::Auto, false, false),
            (ProgressMode::Auto, true, true),
            (ProgressMode::Auto, false, true),
        ] {
            let (tracker, guard) = ProgressGuard::start(mode, is_tty, suppressed);
            assert!(!guard.is_active());
            tracker.inc_files(2);
            tracker.add_bytes(512);
            tracker.inc_errors(1);
            assert_eq!(
                tracker.snapshot(),
                ProgressSnapshot {
                    files: 2,
                    bytes: 512,
                    errors: 1,
                }
            );
            guard.finish();
        }
    }

    #[test]
    fn debounced_fast_finish_exits_immediately_without_blocking() {
        let start = Instant::now();
        let (tracker, guard) = ProgressGuard::start(ProgressMode::Always, false, false);
        assert!(guard.is_active());
        tracker.inc_files(3);
        tracker.add_bytes(4096);
        guard.finish();
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "fast finish should not wait for 250 ms debounce, took {elapsed:?}"
        );
    }

    #[test]
    fn debounced_fast_drop_exits_immediately_without_blocking() {
        let start = Instant::now();
        {
            let (tracker, guard) = ProgressGuard::start(ProgressMode::Auto, true, false);
            assert!(guard.is_active());
            tracker.inc_files(1);
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "dropping active guard should not wait for 250 ms debounce, took {elapsed:?}"
        );
    }

    #[test]
    fn ticker_never_draws_when_finished_before_debounce() {
        let tracker = ProgressTracker::default();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let bg_tracker = tracker.clone();
        let bg_lines = Arc::clone(&lines);

        let handle = thread::spawn(move || {
            run_ticker(
                &bg_tracker,
                Duration::from_millis(250),
                Duration::from_millis(25),
                Duration::from_millis(80),
                |line| {
                    bg_lines.lock().unwrap().push(line.to_string());
                    Ok(())
                },
            )
        });

        tracker.mark_done();
        handle.thread().unpark();
        let drew = handle.join().unwrap();

        assert!(!drew);
        assert!(lines.lock().unwrap().is_empty());
    }

    #[test]
    fn ticker_draws_after_debounce_expires() {
        let tracker = ProgressTracker::default();
        tracker.inc_files(2);
        tracker.add_bytes(2048);
        let lines = Arc::new(Mutex::new(Vec::new()));
        let bg_tracker = tracker.clone();
        let bg_lines = Arc::clone(&lines);

        let handle = thread::spawn(move || {
            run_ticker(
                &bg_tracker,
                Duration::from_millis(10),
                Duration::from_millis(5),
                Duration::from_millis(10),
                |line| {
                    bg_lines.lock().unwrap().push(line.to_string());
                    bg_tracker.mark_done();
                    Ok(())
                },
            )
        });

        let drew = handle.join().unwrap();
        let rendered = lines.lock().unwrap();

        assert!(drew);
        assert_eq!(rendered.len(), 1);
        assert!(rendered[0].starts_with("2 files | 2.0 KiB ("));
    }
}
