use rayon::iter::ParallelIterator;
use std::fs::{FileType, read_dir, symlink_metadata};
use std::io;
use std::path::{Path, PathBuf};

use rayon::iter::IntoParallelRefIterator;

enum FilePathTypes {
    File,
    SymLink,
    Dir,
    Other,
}

struct DirData {
    path: std::path::PathBuf,
    file_type: std::fs::FileType,
}

fn classify_path(file_type: FileType) -> FilePathTypes {
    if file_type.is_symlink() {
        FilePathTypes::SymLink
    } else if file_type.is_dir() {
        FilePathTypes::Dir
    } else if file_type.is_file() {
        FilePathTypes::File
    } else {
        FilePathTypes::Other
    }
}

pub fn process_path(root_path: &Path) -> Result<Vec<PathBuf>, std::io::Error> {
    let root_data = symlink_metadata(root_path)?;
    let root_type = classify_path(root_data.file_type());

    fn walk(child: &Path, kind: FilePathTypes) -> Result<Vec<PathBuf>, std::io::Error> {
        let mut path_list: Vec<PathBuf> = Vec::new();
        match kind {
            FilePathTypes::File => path_list.push(child.to_owned()),

            FilePathTypes::Dir => {
                let entries: Vec<DirData> = read_dir(child)?
                    .map(|res: Result<std::fs::DirEntry, io::Error>| {
                        res.and_then(|e: std::fs::DirEntry| {
                            let data = DirData {
                                path: e.path(),
                                file_type: e.file_type()?,
                            };
                            Ok(data)
                        })
                    })
                    .collect::<io::Result<Vec<DirData>>>()?;
                let collection: Result<Vec<Vec<PathBuf>>, io::Error> = entries
                    .par_iter()
                    .map(|e| walk(&e.path, classify_path(e.file_type)))
                    .collect();
                path_list.extend(collection?.into_iter().flatten());
            }

            FilePathTypes::SymLink => {
                eprintln!("Skippping SymLink at path: {}", child.display())
            }

            FilePathTypes::Other => {}
        }
        Ok(path_list)
    }

    walk(root_path, root_type)
}
