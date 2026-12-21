use sha2::{self, Digest, Sha256};
use std::fs::{File, symlink_metadata};

use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::{env, process::ExitCode};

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

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();

    if !(2..=3).contains(&args.len()) {
        eprintln!("Usage: {} <Path-To-File> [Hash-To-Check]", args[0]);
        return ExitCode::from(2);
    }

    let file_path = Path::new(&args[1]);

    let hashed_string = match hash_file(file_path) {
        Ok(hashed_string) => hashed_string,
        Err(e) => {
            eprintln!("Error hashing '{:?}': {e}", file_path);
            return ExitCode::FAILURE;
        }
    };

    println!("{hashed_string}  {}", file_path.display());

    if let Some(input) = args.get(2) {
        if input.chars().count() != 64 {
            eprintln!("User passed invalid hash");
            return ExitCode::FAILURE;
        }
        let matched = hashed_string.eq_ignore_ascii_case(input);

        if !matched {
            eprintln!("HASHES DO NOT MATCH");
            return ExitCode::FAILURE;
        } else {
            println!("MATCH");
        }
    };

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
