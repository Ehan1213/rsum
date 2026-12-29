# rsum

Fast parallel file and directory hashing—drop-in compatible with `sha256sum` by default, with BLAKE3, XXH3, Merkle tree digests, and structured JSON output.

Output uses the same `<hash>  <path>` format as `sha256sum`, while walking directories in parallel, streaming results, and verifying checksum files across all your cores.

## Install

### Prebuilt binaries (recommended)

**macOS / Linux:**

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Ehan1213/rsum/releases/latest/download/rsum-installer.sh | sh
```

**Windows (PowerShell):**

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://github.com/Ehan1213/rsum/releases/latest/download/rsum-installer.ps1 | iex"
```

Prebuilt archives are published on the [GitHub Releases](https://github.com/Ehan1213/rsum/releases) page for Linux (`x86_64`, `aarch64`), macOS (`x86_64`, `aarch64`), and Windows (`x86_64`).

### From source (crates.io)

Requires a recent stable Rust toolchain:

```sh
cargo install rsum
```

## Usage

```sh
rsum file.iso                          # one file (SHA-256, drop-in sha256sum)
cat file.iso | rsum                    # read from stdin (or pass -)
rsum -e <HASH> file.iso                # exit 1 unless the hash matches
rsum -r src/ docs/ notes.txt           # any mix of files and directories
rsum -r -j 4 src/                      # limit to 4 threads

rsum -r src/ > hashes.txt              # save hashes...
rsum -c hashes.txt                     # ...and verify them in parallel (sha256sum -c compatible)

rsum -a blake3 -r src/                 # pick algorithm: sha256 (default), blake3, xxh3
rsum --tree --gitignore src/           # deterministic Merkle digest for a directory tree
rsum -r -S --exclude target --json .   # sorted, filtered, machine-readable JSON output
rsum --completions bash                # generate shell completions (bash, zsh, fish, powershell, elvish)
```

## Behavior

- Directories need `-r` (except `--tree`, which walks directories automatically). Without `-r`, directories are reported as errors.
- Output under `-r` streams as files finish; pass `-S`/`--sort` for deterministic byte-order sorting.
- Explicit CLI symlinks are followed like `sha256sum`. Under `-r`, symlinks are skipped by default with a single summary line on stderr (pass `-v` to list each skipped symlink, or `-L`/`--follow` to follow symlinks with cycle detection).
- Errors go to stderr, the remaining files are still hashed, and the exit code is 1.
- Compatible with GNU `sha256sum` flags (`-b`, `-t`, `--tag`, `-z`, `-c`, `--ignore-missing`, `--quiet`, `--status`, `--strict`, `-w`) and filename escaping.
- Terminal colors (`--color`) and debounced progress (`--progress`, after 250 ms) activate automatically on TTYs and disable cleanly when piped or when `NO_COLOR` is set.

## Benchmarks

Measured on WSL2, 2026-12-28 (mean wall time across SHA-256 tools, plus `b3sum` for reference):

| Test set | Cache | `rsum` | `sha256sum` | `xargs -P` | `rgh` | `hashit` | `b3sum` (BLAKE3) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Linux source tree (~97k files) | warm | **0.095 s** | 1.249 s (13.1×) | 0.522 s (5.5×) | 0.359 s (3.8×) | 1.794 s (18.8×) | 3.044 s (31.9×) |
| Linux source tree (~97k files) | cold | **2.540 s** | 24.406 s (9.6×) | 2.603 s (+2.5%) | 3.922 s (1.5×) | 3.949 s (1.6×) | 24.776 s (9.8×) |
| Mixed (cargo + 20×50 MiB blobs) | warm | **0.050 s** | 0.427 s (8.6×) | 0.389 s (7.8×) | 0.396 s (8.0×) | 0.329 s (6.6×) | 0.083 s (1.7×) |
| Mixed (cargo + 20×50 MiB blobs) | cold | **0.518 s** | 1.457 s (2.8×) | 0.711 s (1.4×) | 0.948 s (1.8×) | 0.718 s (1.4×) | 1.488 s (2.9×) |
| Single 4 GiB file (`huge.bin`) | warm | **1.589 s** | 1.602 s (+0.8%) | 1.607 s (+1.2%) | 1.605 s (+1.0%) | 3.323 s (2.1×) | 0.071 s (22.3× faster) |
| Single 4 GiB file (`huge.bin`) | cold | **1.909 s** | 2.151 s (+12.7%) | 2.195 s (+15.0%) | 2.265 s (+18.7%) | 3.617 s (1.9×) | 1.447 s (-24.2%) |

Peak RSS for `rsum`: **3.3 MiB** on `huge.bin`, **6.2–6.8 MiB** on `mixed`, **8.4–8.6 MiB** on `tiny` (vs. `102.6 MiB` for `rgh` and `323.2 MiB` for `hashit` on `tiny`).

`rsum` sweeps every SHA-256 workload—both warm and cold—at single-digit MiB peak memory. For multi-core speed on single huge files, pass `-a blake3`.

To reproduce, run `make-test-set.sh`, then `bench.sh`.

## License

MIT