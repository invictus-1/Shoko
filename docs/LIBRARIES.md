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
| `sevenz-rust2` 0.30, `lzma-rust2` 0.27 | 7z, LZMA | Rust, a little unsafe in `lzma-rust2` | Active, can write 7z. A path-escape bug (fixed in 0.21.1) was in its extract helper, which we never call. Its multi-threaded reader can be made to use unlimited memory, so we split the stream ourselves. `lzma-rust2` is in `vendor` with one addition: a block can be packed in pieces side by side, with repeats that we look for ourselves on all cores, in safe Rust. |
| `bzip2`, `libbz2-rs-sys` | bz2, older 7z files | Rust ports, with unsafe inside | Come with `sevenz-rust2`. |
| `lepton_jpeg` 0.5.9 | Photos in a `.shoko` | Rust, a little unsafe | By Microsoft, who store pictures with it. Takes about a fifth off a JPEG and gives back the very same file. Pinned exactly, because old archives need it. |
| `preflate-rs` 0.7.6, in `vendor` | Zips, PDFs and PNGs in a `.shoko` | Rust | By Microsoft. Finds out how Deflate data was made, so it can be packed better and made again. Ours has a few small changes: limits for memory and for damaged data, and stopping halfway. See its README. |
| `bitcode` 0.6.9, `cabac` 0.15, `default-boxed`, `wide`, `rayon` | Come with those two | Rust, a little unsafe | `bitcode` and `cabac` decide what the bytes mean, so both are pinned. `cabac` is under the LGPL 3, which fits with our GPL 3. |
| `ppmd-rust` 1.6 | Text in a `.shoko` | Rust port, with unsafe inside | Was here already for old 7z files. |
| `rars` 0.13.6 | Opening RAR | Rust, unsafe only in one small module for fast math | Reads every RAR version, has limits for memory and headers, and never creates files for us. It is young (April 2026), large, and from one maintainer, so its version is pinned exactly, it runs behind crash catching, and it is fuzzed. Versions before 0.13.6 could be led outside the folder by links (GHSA-xwq4-5cmw-jqfr). That never reached Shoko, which makes no links and checks every name itself; a test with a rigged archive keeps watch. The official RAR code is C++ with a history of serious holes. |
| `chrono` | Comes with `rars` | Rust | Flagged unmaintained (RUSTSEC-2026-0543), no known hole. `rars` only uses it for local time. Goes as soon as `rars` drops it. |
| `delharc` 0.8 | LZH decoding | Rust | Small. Its `chrono` feature is off. |
| `lzxd` 0.2 | LZX in CAB files | Rust | Small. We read the CAB container ourselves, like ISO and UDF, which have no compression. |
| `aes`, `ctr`, `hmac`, `sha1`, `pbkdf2` | Zip passwords | Rust, with unsafe inside for the processor's AES instructions | RustCrypto, the standard choice. SHA-1 is what the zip standard demands; its known weakness does not affect this use. |
| `cbc`, `sha2` | 7z passwords, SHA-256 checksums | Rust, with unsafe inside | RustCrypto. Come with `sevenz-rust2`. We set the same slowness as 7-Zip ourselves, though it is the default since 0.30. |
| `getrandom` 0.4 | Random numbers for encryption | Rust, calls Windows | Uses Windows' own generator. |
| `encoding_rs` | Shift-JIS names | Rust | Firefox's decoder. |
| `crc32fast` | Checksums | Rust | Hardware-accelerated, no known issues found. |
| `jiff` 1.1 | ZIP local times | Rust | Replaced `chrono`, flagged unmaintained (RUSTSEC-2026-0543). |
| `egui`, `eframe` 0.38 | The window | Rust, with unsafe inside for graphics | Native and small, no browser engine. Default features are off. |
| `accesskit`, with `accesskit_winit`, `accesskit_windows`, `accesskit_consumer` | Telling screen readers what is in the window | Rust, calls Windows, with unsafe inside for that | Come with `eframe`, whose `accesskit` feature is on. It only does something once a screen reader asks. What a reader may press goes through `crates/look/src/voice.rs` first, so nothing behind a question can be pressed. Its Linux part (`atspi`, `zbus`) is in `Cargo.lock` but never built for Windows; `zvariant`, `zvariant_derive` and `zbus_names` in it are flagged unmaintained (RUSTSEC-2026-0370, -0372), no known hole. `accesskit_windows` is our own copy in `vendor` with one line more, so that typed letters aren't said twice (its README.md says which); `cargo audit` doesn't see a copy, so look at AccessKit's news by hand until it can go. |
| `arboard`, `clipboard-win` | Copy and paste | Rust, calls Windows | Come with `eframe`. |
| `image` 0.25, with `png`, `zune-jpeg`, `gif`, `image-webp` | Quick look at pictures | Rust | The standard choice, and partly there already for copy and paste. Only six common formats are on, and it refuses pictures that need more than 512 MB. |
| `minisign-verify` 0.3 | Checking that an update is really ours | Rust, a little unsafe, no dependencies | By the maker of minisign. Seikatsu uses it too. |
| `rfd` 0.18 | Windows' own file pickers | Rust, calls Windows | Same version as Shorui and Ongaku. |
| `windows` 0.62, `windows-core` 0.62, `raw-window-handle` 0.6 | Installer: shortcuts, registry, rounded corners. App: dragging files out, the Recycle Bin, opening settings pages, free memory | Rust, calls Windows | Microsoft's own bindings. Used in two files, see SECURITY.md. |

Fonts are the ones that come with Windows. After changing dependencies, run `python build-support/notices.py`.

## Rejected

| Crate | Why |
|---|---|
| `zip` | 15 advisory entries in OSV, most from 2026, and a much bigger dependency tree. |
| `xz2` | No release since 2022. |
| `chrono` | Unmaintained (RUSTSEC-2026-0543). Only tolerated inside `rars`, see above. |
| `unrar` | The official C++ code, the kind this project avoids. |
| `cab`, `hadris-iso` | Not needed: both containers are simple enough to read ourselves, with the same limits and reports as everywhere else. |

