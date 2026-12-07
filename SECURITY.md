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

## What Shoko guarantees when changing an archive

- A complete new archive is written beside the old one and only then takes its place. If anything fails, the old one
  is untouched. The window always asks before adding or deleting.
- Converting makes a new archive and never touches the old one. A password is kept. If anything would be lost, Shoko
  refuses.
- Unchanged zip entries are copied byte for byte. Other types are unpacked and packed again; if anything would be lost
  that way, Shoko refuses. Hidden and read-only marks on files in a 7z are not kept.
- A downloaded archive keeps its "downloaded" marker.

## The Recycle Bin

Off unless you turn it on. An archive only goes there after everything in it was unpacked without a problem, and never
if files were skipped. On drives without a Recycle Bin it stays where it is.

## Copies

Opening, dragging or copying a file out of an archive puts a normal, unencrypted copy in Windows' temporary folder.
Opening an archive inside another one does too, until you leave it. Changing a locked 7z, or converting any archive,
does the same beside the archive while it works. Quick look only uses memory. Copies are deleted when the change is
done, when a drag is cancelled, or by Shoko the next time it starts after one day (opened files: one week).

## Updates

- While its main window is open, Shoko asks GitHub for its newest release twice a day. This can be turned off in
  Settings. It is the only thing Shoko uses the network for, and nothing is downloaded or installed until you agree.
- Windows' own `curl.exe` does the talking, over HTTPS only. The address is fixed in the program, and the download runs
  only if it matches the SHA-256 that GitHub lists for it.
- Updates are not signed separately, so they are as safe as the GitHub account that publishes them.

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

- Our own code contains no `unsafe` (`forbid(unsafe_code)`), with two written exceptions for Windows calls that Rust
  cannot check. `crates/setup/src/win.rs` makes shortcuts and registry entries for the installer and never touches
  archives. `crates/shell/src/lib.rs` hands files that already exist on disk to Explorer and other programs or
  the Recycle Bin, opens Windows' settings and the release page, and asks how much memory is free.
- The only C code is libzstd. RAR files are read by a Rust library inside Shoko, not in a separate process: it has
  limits for memory, and a crash in it only fails that archive.
- Every reader has a fuzz target in `fuzz/`, run in CI. Before a release, run each for longer: `cargo +nightly fuzz run zip`.
- `cargo audit` and `cargo deny` run on every change and weekly.
