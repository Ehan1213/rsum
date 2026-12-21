use sha2::{self, Digest, Sha256};
use std::fs::File;

use std::io::{self, BufRead, BufReader};
use std::{env, process::ExitCode};

const READ_BUFFER: usize = 65536;

fn hash_file<T: BufRead>(mut source: T) -> Result<[u8; 32], io::Error> {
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
    let mut hashstr = String::new();
    for b in hex.iter() {
        hashstr.push_str(&format!("{:02x}", b));
    }
    hashstr
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();

    if !(2..=3).contains(&args.len()) {
        eprintln!("Usage: {} <Path-To-File> [Hash-To-Check]", args[0]);
        return ExitCode::from(2);
    }

    let file = match File::open(&args[1]) {
        Ok(file) => file,
        Err(e) => {
            eprintln!("Error opening '{}': {e}", args[1]);
            return ExitCode::FAILURE;
        }
    };

    let reader = BufReader::with_capacity(READ_BUFFER, file);

    let hex = match hash_file(reader) {
        Ok(hex) => hex,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let hashstr = format_hash(hex);

    println!("SHA-256 hash of {} is: {}", args[1], hashstr);

    if let Some(input) = args.get(2) {
        if input.chars().count() != 64 {
            eprintln!("User passed invalid hash");
            return ExitCode::FAILURE;
        }
        let matched = hashstr.eq_ignore_ascii_case(input);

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
