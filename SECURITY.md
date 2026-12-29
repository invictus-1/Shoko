# Security

Please report vulnerabilities privately through the repository's **Security > Report a vulnerability** page,
not in a public issue.

## What Shoko guarantees when unpacking

- Every path goes through one sanitizer (`crates/core/src/sanitize.rs`). `..`, absolute, drive and network
  paths are refused. Device names, stream colons and text-direction tricks are neutralised and reported.
- Links inside archives are never created, and existing links or junctions are never followed.
- Existing files are only replaced if you chose that, and only after the new file passed its checks.
- Zip-bomb limits count bytes actually written, not what the archive claims. Past 1 GB, anything over 250 times the
  archive's size stops and asks first. Overlapping ZIP entries are refused, and file lists that would fill the memory too.
- The archive being unpacked is never replaced by a file inside it.
- Damage that only shows in a checksum at the very end of a .tar.gz, .xz, .bz2 or .zst is reported. The files are kept,
  because it doesn't say which one is wrong.
- If the archive was downloaded, the files it contains get the same Windows "downloaded" marker. If a drive
  cannot store it, Shoko says so.
- A file's extension picks the reader, and its contents must match. Contents alone never pick a reader.

Not covered: another program on the same PC swapping folders for links while Shoko is unpacking.

## What Shoko guarantees when changing an archive

- A complete new archive is written beside the old one and only then takes its place. If anything fails, the old one
  is untouched. The window always asks before adding or deleting.
- Two changes to the same archive wait for each other. If another program changed it meanwhile, Shoko leaves it alone.
- Converting makes a new archive and never touches the old one. A password is kept. If anything would be lost, Shoko
  refuses.
- Unchanged zip entries are copied byte for byte. Other types are unpacked and packed again; if anything would be lost
  that way, Shoko refuses. Hidden and read-only marks on files in a 7z are not kept.
  Converting also drops Linux permissions and comments.
- A downloaded archive keeps its "downloaded" marker.

## What Shoko guarantees for its own format

- While packing, every block and every photo, PNG, zip or PDF that gets opened is unpacked again and compared before it
  counts. Whatever doesn't come back exactly the same is stored in a simpler way.
- Every later version opens what an earlier one made. The format is written down in `docs/FORMAT.md`.
- With a password, names, sizes and contents are encrypted (AES-256), and any change is noticed.

## The Recycle Bin

Off unless you turn it on. An archive only goes there after everything in it was unpacked without a problem, and never
if files were skipped. On drives without a Recycle Bin it stays where it is.

## Copies

Opening, dragging or copying a file out of an archive puts a normal, unencrypted copy in Windows' temporary folder.
Opening an archive inside another one does too, until you leave it. Changing a locked 7z or shoko, or converting any archive,
does the same beside the archive while it works. Quick look only uses memory. Copies are deleted when the change is
done, when a drag is cancelled or its question isn't answered, or by Shoko the next time it starts after one day (opened
files: one week). Uninstalling removes them too, except those another program still has open. After a crash or a power
cut, Shoko removes its half-done work the next time it starts, if the archive it comes from is still there unchanged.
What it was unpacking for you stays until you choose "Remove it"; then only files Shoko made and nobody changed go.
Anything it can't be sure about stays, and it tells you where. Opened files are
read-only copies, since changes to them would not reach the archive.

## Updates

- While its main window is open, Shoko asks GitHub for its newest release twice a day. This can be turned off in
  Settings. It is the only thing Shoko uses the network for, and nothing is downloaded or installed until you agree.
- Windows' own `curl.exe` does the talking, over HTTPS only. The address is fixed in the program, and the download runs
  only if it matches the SHA-256 that GitHub lists for it.
- An update also has to carry a signature for exactly that version, made with a key that is not on GitHub. Someone who
  broke into the GitHub account still could not push a fake Shoko.

## Passwords

- New zip and 7z archives use AES-256, with fresh random values for every archive. The old, breakable zip
  encryption can be opened but is never created. A `.tar.zst` cannot have a password, and asking for one is an error.
- A 7z with a password hides its file names. A zip cannot: names, sizes and dates stay readable.
- Zip's encryption standard fixes how slowly passwords can be guessed, and it is fast by today's standards. Use a long
  password, or 7z.
- A password is kept in memory while its archive or job is open, and never saved. It is not wiped from memory
  afterwards. The command line reads it from the keyboard or a pipe, never from its arguments.
- If files are dropped out of a locked archive, a second Shoko asks for the password, because Windows keeps the first one
  busy until the drop is over. It answers through a pipe only the first one can read, and closes with it.
- 7z has no tamper-proof seal, only checksums. Zip entries are sealed and checked.

## The list of problems

Settings, Problems shows what went wrong lately. It is in `%LOCALAPPDATA%\Shoko\Problems`, as plain text.

- An entry is one of the fixed sentences in `crates/problems/src/problem_list.rs`, the time, the place in Shoko's own code,
  and at most a number from Windows or GitHub. The code has no way to pass it a name, a path, an error's text or anything
  typed. Wrong passwords are not noted at all.
- Nothing is sent. Entries go after 30 days, the list can be switched off, and uninstalling removes it.
- Only one Shoko keeps the list. Others that are open hand it four numbers in a small file.

## Administrator rights

- Shoko's window, setup and uninstaller stop at once when they are started with "Run as administrator", before they read
  or write anything. With those rights, a planted link could make them write where only administrators may. Where Windows
  gives every program these rights, they start.
- To unpack into a protected folder, use the command line program (`crates/cli`) in a terminal with those rights.
- Uninstalling removes only files and folders with Shoko's own names, and nothing behind a link. In
  `%TEMP%\Shoko-work`, notes about half-done work that still exists stay, so a later Shoko can clean it up.

## How it is checked

- Our own code contains no `unsafe` (`forbid(unsafe_code)`), with five written exceptions for Windows calls that Rust
  cannot check. `crates/setup/src/win.rs` makes shortcuts and registry entries for the installer and never touches
  archives. `crates/shell/src/lib.rs` hands files that already exist on disk to Explorer and other programs or
  the Recycle Bin, opens Windows' settings and the release page, asks how much memory is free and whether it runs as administrator, hears when Windows signs
  out, and hides a password typed in the command line. `crates/problems` asks for the local time, Windows' version and
  since when the PC runs. `crates/words` asks which language Windows uses.
  `crates/menu` is the optional Windows 11 menu. It runs in its own process, reads the names of the chosen files and
  starts Shoko with them. It is not in the setup, see `build-support/menu.ps1`.
- The only C code is libzstd. RAR files are read by a Rust library inside Shoko, not in a separate process: it has
  limits for memory, and a crash in it only fails that archive.
- Every reader has a fuzz target in `fuzz/`, run in CI. Before a release, run each for longer: `cargo +nightly fuzz run zip`.
- `cargo audit` and `cargo deny` run on every change and weekly.
