# Library review

Reviewed 2026-12-06 against crates.io, the OSV vulnerability database, and the source of each crate.
Nothing is added without an entry here. `Cargo.lock` pins exact versions.

## In use

| Crate | For | Code | Why |
|---|---|---|---|
| `rawzip` 0.5 | ZIP structure | Rust, no unsafe, no dependencies | Built for parallel reading and writing. No known vulnerabilities. Leaves paths and file creation to us. Small project with one maintainer. |
| `flate2` + `zlib-rs` | Deflate, gzip | Rust, with unsafe inside | Maintained by the Rust project and Trifecta Tech. One old denial-of-service bug, fixed in 2024. |
| `zstd` 0.14 | Zstandard | **C** (Meta's libzstd) | The reference implementation. The Rust version, `ruzstd`, was passed over for speed (not measured here). |
| `tar` 0.4.46 | Tar headers | Rust | Past vulnerabilities were mostly in its unpack functions, which we never call. 0.4.45 and 0.4.46 fixed header-parsing bugs, so never go below 0.4.46. |
| `sevenz-rust2` 0.27, `lzma-rust2` 0.26 | 7z, LZMA | Rust, a little unsafe in `lzma-rust2` | Active, can write 7z. A path-escape bug (fixed in 0.21.1) was in its extract helper, which we never call. Its multi-threaded reader can be made to use unlimited memory, so we split the stream ourselves. |
| `bzip2`, `libbz2-rs-sys`, `ppmd-rust` | Older 7z files | Rust ports, with unsafe inside | Come with `sevenz-rust2`. |
| `aes`, `ctr`, `hmac`, `sha1`, `pbkdf2` | Zip passwords | Rust, with unsafe inside for the processor's AES instructions | RustCrypto, the standard choice. SHA-1 is what the zip standard demands; its known weakness does not affect this use. |
| `cbc`, `sha2` | 7z passwords, SHA-256 checksums | Rust, with unsafe inside | RustCrypto. Come with `sevenz-rust2`. Its default makes passwords quick to guess, so we set the same slowness as 7-Zip. |
| `getrandom` 0.4 | Random numbers for encryption | Rust, calls Windows | Uses Windows' own generator. |
| `encoding_rs` | Shift-JIS names | Rust | Firefox's decoder. |
| `crc32fast` | Checksums | Rust | Hardware-accelerated, no known issues found. |
| `jiff` 1.1 | ZIP local times | Rust | Replaced `chrono`, flagged unmaintained (RUSTSEC-2026-0543). |
| `egui`, `eframe` 0.37 | The window | Rust, with unsafe inside for graphics | Native and small, no browser engine. Same version as Shorui and Ongaku. Default features are off. |
| `arboard`, `clipboard-win` | Copy and paste | Rust, calls Windows | Come with `eframe`. |
| `rfd` 0.18 | Windows' own file pickers | Rust, calls Windows | Same version as Shorui and Ongaku. |
| `windows` 0.62, `raw-window-handle` 0.6 | Installer: shortcuts, registry, rounded corners. App: dragging files out, opening settings pages | Rust, calls Windows | Microsoft's own bindings. Used in two files, see SECURITY.md. |

Fonts are the ones that come with Windows. After changing dependencies, run `python build-support/notices.py`.

## Rejected

| Crate | Why |
|---|---|
| `zip` | 15 advisory entries in OSV, most from 2026, and a much bigger dependency tree. |
| `xz2` | No release since 2022. |
| `chrono` | Unmaintained (RUSTSEC-2026-0543). |

## Planned, not added yet

| Format | Candidate | Verdict |
|---|---|---|
| xz | `lzma-rust2` 0.26 | Go. Already in use for 7z. |
| bz2 | `bzip2` with `libbz2-rs-sys` | Go. Already in use for 7z. |
| LZH | `delharc` 0.8 | Go, with a check: it lists `chrono` as a dependency. See if that can be turned off. |
| CAB | `cab` 0.6 | Go, with fuzzing. Last release 2024, but the repository is still active. |
| ISO | `hadris-iso` 2.5 | Test first against real discs, including Shift-JIS names. |
| RAR | `rars` 0.13 or `unrar` | Undecided. `rars` is Rust but only dates from April 2026 and is very large. `unrar` is the official C++ code, the kind of code this project avoids; if used, it should run in a separate restricted process. |
