# Security

Please report vulnerabilities privately through the repository's **Security > Report a vulnerability** page,
not in a public issue.

## What Shoko guarantees when unpacking

- Every path goes through one sanitizer (`crates/core/src/sanitize.rs`). `..`, absolute, drive and network
  paths are refused. Device names, stream colons and text-direction tricks are neutralised and reported.
- Links inside archives are never created, and existing links or junctions are never followed.
- Existing files are only replaced if you chose that, and only after the new file passed its checks.
- Zip-bomb limits count bytes actually written, not what the archive claims. Overlapping ZIP entries are refused.
- If the archive was downloaded, the files it contains get the same Windows "downloaded" marker. If a drive
  cannot store it, Shoko says so.
- A file's extension picks the reader, and its contents must match. Contents alone never pick a reader.

Not covered: another program on the same PC swapping folders for links while Shoko is unpacking.

## Passwords

- New zip and 7z archives use AES-256, with fresh random values for every archive. The old, breakable zip
  encryption can be opened but is never created. A `.tar.zst` cannot have a password, and asking for one is an error.
- A 7z with a password hides its file names. A zip cannot: names, sizes and dates stay readable.
- Zip's encryption standard fixes how slowly passwords can be guessed, and it is fast by today's standards. Use a long
  password, or 7z.
- A password is kept in memory while its archive or job is open, and never saved. It is not wiped from memory
  afterwards. The command line reads it from the keyboard or a pipe, never from its arguments.
- 7z has no tamper-proof seal, only checksums. Zip entries are sealed and checked.

## How it is checked

- Our own code contains no `unsafe` (`forbid(unsafe_code)`), with one written exception: `crates/setup/src/win.rs`.
  The installer needs Windows calls for shortcuts and the registry that Rust cannot check. They are all in that one
  file, each with its reason, and it never touches archives.
- The only C code is libzstd. Every reader has a fuzz target in `fuzz/`, run in CI. Before a release, run each for
  longer: `cargo +nightly fuzz run zip`.
- `cargo audit` and `cargo deny` run on every change and weekly.
