use std::fs::{read_dir, symlink_metadata};
use std::path::{Path, PathBuf};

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
            for maybe_file in read_dir(path)? {
                let file = maybe_file?;
                path_list.extend(process_path(&file.path())?)
            }
        }

        FilePathTypes::SymLink => {}

        FilePathTypes::Other => {}
    }
    Ok(path_list)
}
