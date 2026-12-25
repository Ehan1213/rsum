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

    #[arg(short = 'j', long)]
    threads: Option<u8>,

    #[arg(short, long)]
    recurse: bool,

    #[arg(short, long)]
    expect: Option<String>,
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
        path_list.extend(process_path(&path, cli.recurse));
    }

    let mut files = Vec::new();

    for res in path_list {
        match res {
            Ok(p) => files.push(p),
            Err(error) => {
                failed = true;
                eprintln!(
                    "Walking failed on {0} with: {1}",
                    error.path.display(),
                    error.error,
                )
            }
        }
    }

    if let Some(_expect) = &cli.expect
        && files.len() != 1
    {
        eprintln!("Error: Expected 1 file to compare to input hash");
        return ExitCode::FAILURE;
    }

    let hash_list: Vec<FileHash> = files
        .par_iter()
        .map(|p| FileHash {
            hash: hash_file(p),
            path: p.to_path_buf(),
        })
        .collect();

    failed |= hash_list.iter().any(|r| r.hash.is_err());

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    for hash in &hash_list {
        match &hash.hash {
            Ok(h) => match writeln!(out, "{h}  {}", hash.path.display()) {
                Ok(_) => {
                    if let Some(expect) = &cli.expect
                        && !h.eq_ignore_ascii_case(expect)
                    {
                        eprintln!("Error input hash: {expect} does not match {h}");
                        return ExitCode::FAILURE;
                    }
                }
                Err(e) => {
                    eprintln!("Error {e} on {}", hash.path.display());
                    failed = true;
                    break;
                }
            },
            Err(e) => eprintln!("Error on {}: {e}", hash.path.display()),
        }
    }

    if let Err(e) = out.flush() {
        eprintln!("Error on writing to stdout: {e}");
        failed = true;
    }

    if failed {
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
