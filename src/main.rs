use clap::Parser;
use sha2::{self, Digest, Sha256};
use std::fs::{File, read_dir, symlink_metadata};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::FilePathTypes::{Dir, Other, SymLink};

const READ_BUFFER: usize = 65536;

enum FilePathTypes {
    File,
    SymLink,
    Dir,
    Other,
}

fn classify_path(path: &Path) -> Result<FilePathTypes, std::io::Error> {
    let metadata = symlink_metadata(path)?;
    if metadata.is_symlink() {
        Ok(SymLink)
    } else if metadata.is_dir() {
        Ok(Dir)
    } else if metadata.is_file() {
        Ok(FilePathTypes::File)
    } else {
        Ok(Other)
    }
}

fn process_path(path: &Path) -> Result<Vec<PathBuf>, std::io::Error> {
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

fn get_hex<T: BufRead>(mut source: T) -> Result<[u8; 32], io::Error> {
    let mut hasher = Sha256::new();

    loop {
        let buffer = &source.fill_buf()?;

        let length = buffer.len();

        if length == 0 {
            break;
        }

        hasher.update(buffer);

        source.consume(length);
    }
    let hash: sha2::digest::Output<sha2::Sha256> = hasher.finalize();
    Ok(hash.into())
}

fn format_hash(hex: [u8; 32]) -> String {
    let mut hashed_string = String::new();
    for b in hex.iter() {
        hashed_string.push_str(&format!("{:02x}", b));
    }
    hashed_string
}

fn hash_file(path: &Path) -> Result<String, io::Error> {
    let file = File::open(path)?;

    let reader = BufReader::with_capacity(READ_BUFFER, file);

    let hex = get_hex(reader)?;

    let hashed_string = format_hash(hex);

    Ok(hashed_string)
}

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[arg(required = true)]
    paths: Vec<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let mut failed = false;

    let mut path_list = Vec::new();

    for path in cli.paths {
        match process_path(&path) {
            Ok(found) => path_list.extend(found),
            Err(e) => {
                eprintln!("Error processing path {e}");
                failed = true
            }
        };
    }

    for item in path_list {
        match hash_file(&item) {
            Ok(hash) => {
                println!("{hash}  {}", item.display());
            }
            Err(e) => {
                eprintln!("Error on {e}: {}", item.display());
                failed = true
            }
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
    fn format_zeros() {
        assert_eq!(
            format_hash([0u8; 32]),
            "0000000000000000000000000000000000000000000000000000000000000000"
        )
    }
}
