use rayon::iter::ParallelIterator;
use std::fs::{FileType, read_dir, symlink_metadata};
use std::io;
use std::path::{Path, PathBuf};

use rayon::iter::IntoParallelRefIterator;

#[derive(PartialEq)]
enum FilePathType {
    File,
    SymLink,
    Dir,
    Other,
}

struct DirData {
    path: std::path::PathBuf,
    file_type: std::fs::FileType,
}

pub struct WalkFail {
    pub error: io::Error,
    pub path: PathBuf,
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

pub fn process_path(root_path: &Path, recurse_flag: bool) -> Vec<Result<PathBuf, WalkFail>> {
    let root_data = match symlink_metadata(root_path) {
        Ok(r) => r,
        Err(error) => {
            return vec![Err(WalkFail {
                error,
                path: root_path.to_path_buf(),
            })];
        }
    };
    let root_type = classify_path(root_data.file_type());

    fn walk(child: &Path, kind: FilePathType) -> Vec<Result<PathBuf, WalkFail>> {
        let mut results: Vec<Result<PathBuf, WalkFail>> = Vec::new();
        match kind {
            FilePathType::File => results.push(Ok(child.to_owned())),

            FilePathType::Dir => {
                let dir_iter: std::fs::ReadDir = match read_dir(child) {
                    Ok(iter) => iter,
                    Err(error) => {
                        results.push(Err(WalkFail {
                            error,
                            path: child.to_path_buf(),
                        }));
                        return results;
                    }
                };

                let mut entries = Vec::new();
                for res in dir_iter {
                    match res {
                        Ok(e) => match e.file_type() {
                            Ok(file_type) => entries.push(DirData {
                                path: e.path(),
                                file_type,
                            }),
                            // Captures the exact child path if `file_type()` fails
                            Err(error) => results.push(Err(WalkFail {
                                error,
                                path: e.path(),
                            })),
                        },
                        // Captures the parent dir path if reading the next entry fails
                        Err(error) => results.push(Err(WalkFail {
                            error,
                            path: child.to_path_buf(),
                        })),
                    }
                }

                // 3. Recurse in parallel and flatten all sub-results into `results`
                let sub_results: Vec<Result<PathBuf, WalkFail>> = entries
                    .par_iter()
                    .flat_map(|e| walk(&e.path, classify_path(e.file_type)))
                    .collect();

                results.extend(sub_results);
            }

            FilePathType::SymLink => {
                eprintln!("Skipping SymLink at path: {}", child.display())
            }

            FilePathType::Other => {}
        }

        results
    }
    if root_type == crate::walk::FilePathType::Dir && !recurse_flag {
        return vec![Err(WalkFail {
            error: io::Error::from(io::ErrorKind::IsADirectory),
            path: root_path.to_path_buf(),
        })];
    }
    walk(root_path, root_type)
}
