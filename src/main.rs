mod hash;
mod walk;
use crate::hash::FileHash;
use crate::hash::hash_file;
use crate::walk::process_path;
use clap::Parser;
use rayon::prelude::*;
use std::io;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[arg(required = true)]
    paths: Vec<PathBuf>,

    #[arg(short, long)]
    threads: Option<u8>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if let Some(threads) = cli.threads {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads as usize)
            .build_global()
            .expect("thread pool already initialised");
    }
    let mut failed = false;

    let mut path_list = Vec::new();

    for path in cli.paths {
        match process_path(&path) {
            Ok(found) => path_list.extend(found),
            Err(e) => {
                eprintln!("Error processing path {e}");
                failed = true;
                break;
            }
        };
    }

    let results: Vec<_> = path_list
        .par_iter()
        .map(|p| FileHash {
            hash: hash_file(p),
            path: p.to_path_buf(),
        })
        .collect();

    failed |= results.iter().any(|r| r.hash.is_err());

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    for result in &results {
        match &result.hash {
            Ok(h) => match writeln!(out, "{h}  {}", result.path.display()) {
                Ok(_) => {}
                Err(e) => {
                    eprintln!("Error {e} on {}", result.path.display());
                    failed = true;
                }
            },
            Err(e) => eprintln!("Error on {}: {e}", result.path.display()),
        }
    }

    if failed {
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
