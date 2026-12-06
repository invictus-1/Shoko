# Shoko 書庫

A fast, modern archiver for Windows. Early development.

| | Open | Create |
|---|---|---|
| zip | yes, also with a password | yes, also splits single big files across all cores. Optional password (AES-256) |
| 7z | yes, unpacks on all cores, also with a password | yes. Optional password (AES-256) that hides file names too |
| tar.zst | yes | yes, with an index for instant listing and all-core unpacking |
| tar, tar.gz, gz, zst | yes | |
| rar, xz, bz2, lzh, iso, cab | planned | |

```
shoko zip     photos.zip photos
shoko 7z      photos.7z photos
shoko fast    photos.tar.zst photos
shoko extract photos.zip
shoko list    photos.zip
shoko test    photos.zip
```

The indexed `.tar.zst` is a normal `.tar.zst` to every other program.

`build-support/make-setup.ps1` builds `dist/Shoko-Setup.exe`.

- `crates/core`: the engine, no UI code
- `crates/app`: the window and the right-click actions
- `crates/setup`: the installer and uninstaller
- `crates/look`: colours, fonts and controls shared by both
- `crates/cli`: the command-line tool
- `bench/run.ps1`: benchmark against NanaZip
- [SECURITY.md](SECURITY.md), [docs/LIBRARIES.md](docs/LIBRARIES.md)

MIT licence.
