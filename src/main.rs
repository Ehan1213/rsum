use sha2::{self, Digest, Sha256};
use std::fs::File;

use std::io::{self, BufRead, BufReader};
use std::{env, process::ExitCode};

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

    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();

    loop {
        let buffer = match reader.fill_buf() {
            Ok(buffer) => buffer,
            Err(e) => {
                eprintln!("Error filling buffer '{}': {e}", args[1]);
                return ExitCode::FAILURE;
            }
        };

        let length = buffer.len();

        if length == 0 {
            break;
        }

        hasher.update(buffer);

        reader.consume(length);
    }
    let hash: sha2::digest::Output<sha2::Sha256> = hasher.finalize();

    let mut hashstr = String::new();
    for b in hash.iter() {
        hashstr.push_str(&format!("{:02x}", b));
    }

    println!("SHA-256 hash of {} is: {}", args[1], hashstr);

    if args.len() == 3 && !hashstr.eq_ignore_ascii_case(&args[2]) {
        eprintln!("HASHES DO NOT MATCH");
        ExitCode::FAILURE
    } else if args.len() == 3 && hashstr.eq_ignore_ascii_case(&args[2]) {
        println!("MATCH");
        ExitCode::SUCCESS
    } else {
        ExitCode::SUCCESS
    }
}
