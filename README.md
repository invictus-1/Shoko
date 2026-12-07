# Shoko 書庫

A fast, modern archiver for Windows. Early development.

**[Download Shoko-Setup.exe](https://github.com/invictus-1/Shoko/releases/latest/download/Shoko-Setup.exe)**. It installs
for your account only, no admin needed. It isn't code-signed, so Windows may warn the first time: choose *More info*, then
*Run anyway*.

| | Open | Create |
|---|---|---|
| zip | yes, also with a password | yes, also splits single big files across all cores. Optional password (AES-256) |
| 7z | yes, unpacks on all cores, also with a password | yes. Optional password (AES-256) that hides file names too |
| tar.zst | yes | yes, with an index for instant listing and all-core unpacking |
| tar, tar.gz, gz, zst | yes | |
| rar, xz, bz2, lzh, iso, cab | planned | |

The command-line tool (`cargo build --release -p shoko-cli`):

```
shoko zip     photos.zip photos
shoko 7z      photos.7z photos
shoko fast    photos.tar.zst photos
shoko extract photos.zip
shoko list    photos.zip
shoko test    photos.zip
shoko add     photos.zip more.jpg
shoko delete  photos.zip photos/old.jpg
```

Zip, 7z and indexed `.tar.zst` archives can be changed: drop files on an open archive, or delete them. Drag files out
of the window, or copy and paste them.

The indexed `.tar.zst` is a normal `.tar.zst` to every other program.

Settings (the gear, or Ctrl+comma) has themes, defaults for new archives, and updates.

`build-support/make-setup.ps1` builds `dist/Shoko-Setup.exe`. To release, raise the version in `Cargo.toml`, build, and
publish a GitHub release tagged `v1.2.3` with that file attached. Shoko looks for exactly that name.

- `crates/core`: the engine, no UI code
- `crates/app`: the window and the right-click actions
- `crates/shell`: dragging and copying files to other programs
- `crates/setup`: the installer and uninstaller
- `crates/look`: colours, fonts and controls shared by both
- `crates/cli`: the command-line tool
- `bench/run.ps1`: benchmark against NanaZip
- [SECURITY.md](SECURITY.md), [docs/LIBRARIES.md](docs/LIBRARIES.md)

MIT licence.
