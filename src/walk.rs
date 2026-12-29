use crate::filter::{AncestorSet, GitignoreStack, WalkFilter};
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use std::fs::{FileType, metadata, read_dir};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(PartialEq)]
enum FilePathType {
    File,
    SymLink,
    Dir,
    Other,
}

#[derive(Debug)]
pub struct WalkFail {
    pub error: io::Error,
    pub path: PathBuf,
}

#[derive(Debug)]
pub enum WalkItem {
    File(PathBuf),
    SkippedSymlink(PathBuf),
    Error(WalkFail),
}

fn classify_path(file_type: FileType) -> FilePathType {
    if file_type.is_symlink() {
        FilePathType::SymLink
    } else if file_type.is_dir() {
        FilePathType::Dir
    } else if file_type.is_file() {
        FilePathType::File
    } else {
        FilePathType::Other
    }
}

fn walk_dir_batched_inner(
    dir: &Path,
    cancel: &AtomicBool,
    on_files: &(impl Fn(Vec<PathBuf>) + Sync),
    on_other: &(impl Fn(WalkItem) + Sync),
) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }

    let dir_iter = match read_dir(dir) {
        Ok(iter) => iter,
        Err(error) => {
            on_other(WalkItem::Error(WalkFail {
                error,
                path: dir.to_path_buf(),
            }));
            return;
        }
    };

    let mut files = Vec::new();
    let mut subdirs = Vec::new();
    for res in dir_iter {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        match res {
            Ok(entry) => match entry.file_type() {
                Ok(file_type) => match classify_path(file_type) {
                    FilePathType::File => files.push(entry.path()),
                    FilePathType::Dir => subdirs.push(entry.path()),
                    FilePathType::SymLink => on_other(WalkItem::SkippedSymlink(entry.path())),
                    FilePathType::Other => {}
                },
                // Captures the exact child path if `file_type()` fails
                Err(error) => on_other(WalkItem::Error(WalkFail {
                    error,
                    path: entry.path(),
                })),
            },
            // Captures the parent dir path if reading the next entry fails
            Err(error) => on_other(WalkItem::Error(WalkFail {
                error,
                path: dir.to_path_buf(),
            })),
        }
    }

    let no_subdirs = subdirs.is_empty();
    let process_subdirs = || {
        if subdirs.len() == 1 {
            walk_dir_batched_inner(&subdirs[0], cancel, on_files, on_other);
        } else if !subdirs.is_empty() {
            subdirs.into_par_iter().for_each(|subdir| {
                walk_dir_batched_inner(&subdir, cancel, on_files, on_other);
            });
        }
    };

    if files.is_empty() {
        process_subdirs();
    } else if no_subdirs {
        on_files(files);
    } else {
        rayon::join(|| on_files(files), process_subdirs);
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_dir_filtered_batched_inner(
    dir: &Path,
    rel_dir: &Path,
    depth: usize,
    filter: &WalkFilter,
    parent_gitignore: &GitignoreStack,
    ancestors: &AncestorSet,
    cancel: &AtomicBool,
    on_files: &(impl Fn(Vec<PathBuf>) + Sync),
    on_other: &(impl Fn(WalkItem) + Sync),
) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }

    let gitignore = if filter.use_gitignore {
        parent_gitignore.enter_dir(dir, rel_dir)
    } else {
        GitignoreStack::new()
    };

    let dir_iter = match read_dir(dir) {
        Ok(iter) => iter,
        Err(error) => {
            on_other(WalkItem::Error(WalkFail {
                error,
                path: dir.to_path_buf(),
            }));
            return;
        }
    };

    let child_depth = depth + 1;
    let mut files = Vec::new();
    let mut subdirs: Vec<(PathBuf, PathBuf, AncestorSet)> = Vec::new();

    for res in dir_iter {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        match res {
            Ok(entry) => {
                let entry_path = entry.path();
                let entry_rel = rel_dir.join(entry.file_name());
                match entry.file_type() {
                    Ok(file_type) => match classify_path(file_type) {
                        FilePathType::File => {
                            if filter.should_include_file(&entry_rel, &gitignore) {
                                files.push(entry_path);
                            }
                        }
                        FilePathType::Dir => {
                            if filter.should_descend(&entry_rel, child_depth, &gitignore) {
                                if filter.follow_symlinks {
                                    match ancestors.push_if_new(&entry_path) {
                                        Ok(Some(next_anc)) => {
                                            subdirs.push((entry_path, entry_rel, next_anc));
                                        }
                                        Ok(None) => on_other(WalkItem::Error(WalkFail {
                                            path: entry_path,
                                            error: io::Error::other("symlink loop detected"),
                                        })),
                                        Err(error) => on_other(WalkItem::Error(WalkFail {
                                            path: entry_path,
                                            error,
                                        })),
                                    }
                                } else {
                                    subdirs.push((entry_path, entry_rel, AncestorSet::new()));
                                }
                            }
                        }
                        FilePathType::SymLink => {
                            if !filter.follow_symlinks {
                                on_other(WalkItem::SkippedSymlink(entry_path));
                            } else {
                                match metadata(&entry_path) {
                                    Ok(meta) if meta.is_dir() => {
                                        if filter.should_descend(
                                            &entry_rel,
                                            child_depth,
                                            &gitignore,
                                        ) {
                                            match ancestors.push_if_new(&entry_path) {
                                                Ok(None) => on_other(WalkItem::Error(WalkFail {
                                                    path: entry_path,
                                                    error: io::Error::other(
                                                        "symlink loop detected",
                                                    ),
                                                })),
                                                Ok(Some(next_anc)) => {
                                                    subdirs.push((entry_path, entry_rel, next_anc));
                                                }
                                                Err(error) => on_other(WalkItem::Error(WalkFail {
                                                    path: entry_path,
                                                    error,
                                                })),
                                            }
                                        }
                                    }
                                    Ok(meta) if meta.is_file() => {
                                        if filter.should_include_file(&entry_rel, &gitignore) {
                                            files.push(entry_path);
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(error) => on_other(WalkItem::Error(WalkFail {
                                        path: entry_path,
                                        error,
                                    })),
                                }
                            }
                        }
                        FilePathType::Other => {}
                    },
                    Err(error) => on_other(WalkItem::Error(WalkFail {
                        error,
                        path: entry_path,
                    })),
                }
            }
            Err(error) => on_other(WalkItem::Error(WalkFail {
                error,
                path: dir.to_path_buf(),
            })),
        }
    }

    let no_subdirs = subdirs.is_empty();
    let process_subdirs = || {
        if subdirs.len() == 1 {
            let (sub_path, sub_rel, sub_anc) = subdirs.into_iter().next().unwrap();
            walk_dir_filtered_batched_inner(
                &sub_path,
                &sub_rel,
                child_depth,
                filter,
                &gitignore,
                &sub_anc,
                cancel,
                on_files,
                on_other,
            );
        } else if !subdirs.is_empty() {
            subdirs
                .into_par_iter()
                .for_each(|(sub_path, sub_rel, sub_anc)| {
                    walk_dir_filtered_batched_inner(
                        &sub_path,
                        &sub_rel,
                        child_depth,
                        filter,
                        &gitignore,
                        &sub_anc,
                        cancel,
                        on_files,
                        on_other,
                    );
                });
        }
    };

    if files.is_empty() {
        process_subdirs();
    } else if no_subdirs {
        on_files(files);
    } else {
        rayon::join(|| on_files(files), process_subdirs);
    }
}

pub fn walk_dir_batched_until(
    root: &Path,
    filter: &WalkFilter,
    cancel: &AtomicBool,
    on_files: &(impl Fn(Vec<PathBuf>) + Sync),
    on_other: &(impl Fn(WalkItem) + Sync),
) {
    if filter.is_unfiltered() {
        walk_dir_batched_inner(root, cancel, on_files, on_other);
        return;
    }

    if filter.max_depth == Some(0) {
        return;
    }

    let ancestors = if filter.follow_symlinks {
        match AncestorSet::new().push_if_new(root) {
            Ok(Some(set)) => set,
            Ok(None) => AncestorSet::new(),
            Err(error) => {
                on_other(WalkItem::Error(WalkFail {
                    error,
                    path: root.to_path_buf(),
                }));
                return;
            }
        }
    } else {
        AncestorSet::new()
    };

    let root_gitignore = GitignoreStack::new();
    walk_dir_filtered_batched_inner(
        root,
        Path::new(""),
        0,
        filter,
        &root_gitignore,
        &ancestors,
        cancel,
        on_files,
        on_other,
    );
}

pub fn walk_dir_filtered_until(
    root: &Path,
    filter: &WalkFilter,
    cancel: &AtomicBool,
    on_item: &(impl Fn(WalkItem) + Sync),
) {
    walk_dir_batched_until(
        root,
        filter,
        cancel,
        &|files| {
            for p in files {
                on_item(WalkItem::File(p));
            }
        },
        on_item,
    );
}

#[allow(dead_code)]
pub fn walk_dir_streaming(root: &Path, on_item: &(impl Fn(WalkItem) + Sync)) {
    let never_cancel = AtomicBool::new(false);
    walk_dir_filtered_until(root, &WalkFilter::default(), &never_cancel, on_item);
}

#[allow(dead_code)]
pub fn walk_dir_streaming_until(
    root: &Path,
    cancel: &AtomicBool,
    on_item: &(impl Fn(WalkItem) + Sync),
) {
    walk_dir_filtered_until(root, &WalkFilter::default(), cancel, on_item);
}

pub fn process_path_filtered(
    root_path: &Path,
    recurse_flag: bool,
    filter: &WalkFilter,
) -> Vec<WalkItem> {
    let root_meta = match metadata(root_path) {
        Ok(r) => r,
        Err(error) => {
            return vec![WalkItem::Error(WalkFail {
                error,
                path: root_path.to_path_buf(),
            })];
        }
    };

    if root_meta.is_dir() {
        if !recurse_flag {
            return vec![WalkItem::Error(WalkFail {
                error: io::Error::from(io::ErrorKind::IsADirectory),
                path: root_path.to_path_buf(),
            })];
        }
        let items = Mutex::new(Vec::new());
        let never_cancel = AtomicBool::new(false);
        walk_dir_filtered_until(root_path, filter, &never_cancel, &|item| {
            items.lock().expect("walk collector poisoned").push(item);
        });
        items.into_inner().expect("walk collector poisoned")
    } else {
        // Explicit non-directory CLI targets (regular files, symlinks to files,
        // FIFOs, /dev/null, /dev/fd/*) are hashed directly like sha256sum.
        vec![WalkItem::File(root_path.to_path_buf())]
    }
}

#[allow(dead_code)]
pub fn process_path(root_path: &Path, recurse_flag: bool) -> Vec<WalkItem> {
    process_path_filtered(root_path, recurse_flag, &WalkFilter::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rsum_walk_test_{}_{}_{}",
                label,
                std::process::id(),
                id
            ));
            fs::create_dir_all(&path).expect("create temp test dir");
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
    fn regular_file_returns_file_item() {
        let dir = TempDir::new("regular_file");
        let file_path = dir.path().join("hello.txt");
        fs::write(&file_path, b"hello").unwrap();

        let items = process_path(&file_path, false);
        assert_eq!(items.len(), 1);
        match &items[0] {
            WalkItem::File(p) => assert_eq!(p, &file_path),
            other => panic!("expected WalkItem::File, got {other:?}"),
        }
    }

    #[test]
    fn directory_without_recurse_returns_is_a_directory_error() {
        let dir = TempDir::new("dir_no_recurse");

        let items = process_path(dir.path(), false);
        assert_eq!(items.len(), 1);
        match &items[0] {
            WalkItem::Error(fail) => {
                assert_eq!(fail.path, dir.path());
                assert_eq!(fail.error.kind(), io::ErrorKind::IsADirectory);
            }
            other => panic!("expected WalkItem::Error(IsADirectory), got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn recursive_directory_skips_nested_symlink() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("recursive_symlink");
        let root_file = dir.path().join("a.txt");
        let sub_dir = dir.path().join("sub");
        let nested_file = sub_dir.join("b.txt");
        let nested_link = sub_dir.join("link.txt");

        fs::create_dir(&sub_dir).unwrap();
        fs::write(&root_file, b"a").unwrap();
        fs::write(&nested_file, b"b").unwrap();
        symlink(&root_file, &nested_link).unwrap();

        let items = process_path(dir.path(), true);

        let mut files = Vec::new();
        let mut skipped = Vec::new();
        let mut errors = Vec::new();

        for item in items {
            match item {
                WalkItem::File(p) => files.push(p),
                WalkItem::SkippedSymlink(p) => skipped.push(p),
                WalkItem::Error(e) => errors.push(e),
            }
        }

        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        files.sort();
        let mut expected_files = vec![root_file, nested_file];
        expected_files.sort();
        assert_eq!(files, expected_files);
        assert_eq!(skipped, vec![nested_link]);
    }

    #[cfg(unix)]
    #[test]
    fn explicit_symlink_root_is_followed() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("explicit_symlink");
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link.txt");
        fs::write(&target, b"data").unwrap();
        symlink(&target, &link).unwrap();

        let items = process_path(&link, false);
        assert_eq!(items.len(), 1);
        match &items[0] {
            WalkItem::File(p) => assert_eq!(p, &link),
            other => panic!("expected WalkItem::File, got {other:?}"),
        }
    }

    #[test]
    fn missing_path_returns_error() {
        let dir = TempDir::new("missing");
        let missing = dir.path().join("does_not_exist.txt");

        let items = process_path(&missing, false);
        assert_eq!(items.len(), 1);
        match &items[0] {
            WalkItem::Error(fail) => {
                assert_eq!(fail.path, missing);
                assert_eq!(fail.error.kind(), io::ErrorKind::NotFound);
            }
            other => panic!("expected WalkItem::Error(NotFound), got {other:?}"),
        }
    }
}
