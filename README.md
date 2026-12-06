# Shoko 書庫

A fast, modern archiver for Windows. Early development: the engine and a command-line tool work, the app does not exist yet.

| | Open | Create |
|---|---|---|
| zip | yes | yes, also splits single big files across all cores |
| tar.zst | yes | yes, with an index for instant listing and all-core unpacking |
| tar, tar.gz, gz, zst | yes | |
| 7z, rar, xz, bz2, lzh, iso, cab | planned | 7z planned |

```
shoko zip     photos.zip photos
shoko fast    photos.tar.zst photos
shoko extract photos.zip
shoko list    photos.zip
shoko test    photos.zip
```

The indexed `.tar.zst` is a normal `.tar.zst` to every other program.

- `crates/core`: the engine, no UI code
- `crates/cli`: the command-line tool
- `bench/run.ps1`: benchmark against NanaZip
- [SECURITY.md](SECURITY.md), [docs/LIBRARIES.md](docs/LIBRARIES.md)

MIT licence.
