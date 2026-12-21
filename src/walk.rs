use rayon::iter::ParallelIterator;
use std::fs::{read_dir, symlink_metadata};
use std::io;
use std::path::{Path, PathBuf};

use rayon::iter::IntoParallelRefIterator;

enum FilePathTypes {
    File,
    SymLink,
    Dir,
    Other,
}

fn classify_path(path: &Path) -> Result<FilePathTypes, std::io::Error> {
    let metadata = symlink_metadata(path)?;
    if metadata.is_symlink() {
        Ok(FilePathTypes::SymLink)
    } else if metadata.is_dir() {
        Ok(FilePathTypes::Dir)
    } else if metadata.is_file() {
        Ok(FilePathTypes::File)
    } else {
        Ok(FilePathTypes::Other)
    }
}

pub fn process_path(path: &Path) -> Result<Vec<PathBuf>, std::io::Error> {
    let mut path_list: Vec<PathBuf> = Vec::new();

    match classify_path(path)? {
        FilePathTypes::File => path_list.push(path.to_owned()),

        FilePathTypes::Dir => {
            let entries: Vec<PathBuf> = read_dir(path)?
                .map(|res: Result<std::fs::DirEntry, io::Error>| {
                    res.map(|e: std::fs::DirEntry| e.path())
                })
                .collect::<io::Result<Vec<_>>>()?;
            let collection: Result<Vec<Vec<PathBuf>>, io::Error> =
                entries.par_iter().map(|e| process_path(e)).collect();
            path_list.extend(collection?.into_iter().flatten());
        }

        FilePathTypes::SymLink => {
            eprintln!("Skippping SymLink at path: {}", path.display())
        }

        FilePathTypes::Other => {}
    }
    Ok(path_list)
}
