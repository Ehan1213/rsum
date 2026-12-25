# rsum

Fast parallel SHA-256 hashing for files and directories.

Output uses the same `<hash>  <path>` format as `sha256sum`, but rsum walks directories itself and hashes files across all your cores.

## Install

Requires a recent stable Rust toolchain.

```sh
cargo install --git https://github.com/Ehan1213/rsum
```

## Usage

```sh
rsum file.iso              # one file
rsum -e <HASH> file.iso    # exit 1 unless the hash matches
rsum -r src/ docs/ notes.txt  # any mix of files and directories
rsum -r -j 4 src/           # limit to 4 threads

rsum -r src/ > hashes.txt     # save hashes...
sha256sum -c hashes.txt    # ...and verify them later
```

## Behavior

- Directories need `-r`. Without it, they are reported as errors.
- Output is not sorted. Pipe it through `sort` if you need a stable order.
- Symlinks are skipped, with a note on stderr.
- Errors go to stderr, the remaining files are still hashed, and the exit code is 1.
- Unlike `sha256sum`, file names containing newlines or backslashes are not escaped.

## Benchmarks

Measured on WSL2 with a warm cache, 2026-12-21:

| Test set | rsum | Comparison |
| --- | --- | --- |
| Linux source tree (~97k files) | 0.159 s | `xargs -P` + `sha256sum`: 0.639 s |


rsum is best with many files. Each file is hashed on a single thread, so one huge file sees no parallel speedup.

To reproduce, run `make-test-set.sh`, then `bench.sh`.

## License

MIT