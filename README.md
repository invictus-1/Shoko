<div align="center">

<img src="docs/social.jpg" width="100%" alt="Shoko 書庫: a fast, modern archiver for Windows">

### [⬇ Download for Windows](https://github.com/invictus-1/Shoko/releases/latest/download/Shoko-Setup.exe)

Free · No ads · No administrator needed

**Want the whole suite?** [Get Seikatsu](https://github.com/invictus-1/Seikatsu/releases/latest): one installer for every app, and it keeps them up to date.

</div>

- ⚡ **Uses every core you have.** It packed a 3 GB file as a zip in about 2 seconds, where NanaZip took 109.
- 🗄️ **Opens nearly everything:** zip, 7z, rar, tar, iso, cab, lzh and split archives.
- 👀 **Look before you unpack.** Press Space to see a picture or text file inside an archive.
- 🖱️ **Works like a folder.** Drop files in, drag them out, rename, delete, copy and paste.
- 🗂️ **Already have some of the files?** Replace, skip or keep both, for all of them or file by file.
- 🌏 **English, Deutsch, Español, Русский, 中文, 日本語 and 한국어.**

| Browse an archive | Press Space to look inside |
|:---:|:---:|
| <img src="docs/screenshots/browse.png" alt="An archive open in Shoko, with folders on the left and a list of photos"> | <img src="docs/screenshots/preview.png" alt="A photo inside the archive shown large, without unpacking it"> |

**Six themes:** Kura, Washi, Sumi, Ai, Matcha and Sakura.

<img src="docs/screenshots/themes.png" alt="Shoko in all six themes, each with its own drawn background">

<img src="docs/screenshots/new-archive.png" width="390" align="right" alt="The New archive window: name, format, speed or size, parts and a password">

## Install

Run `Shoko-Setup.exe`. It installs for your account only. It isn't signed with a paid certificate, so Windows may warn the
first time: choose **More info**, then **Run anyway**. Open Shoko, its setup and its uninstaller normally: they don't start
with **Run as administrator**.

<br clear="right">

## What it opens and makes

| | Open | Create |
|---|---|---|
| zip | yes, also with a password | yes, also splits single big files across all cores. Optional password (AES-256) |
| 7z | yes, unpacks on all cores, also with a password | yes. Optional password (AES-256) that hides file names too |
| tar.zst | yes | yes, with an index for instant listing and all-core unpacking |
| shoko | yes, also with a password | yes, for the smallest archives. Photos, PNGs, PDFs and zips get smaller too. Optional password (AES-256) that hides file names too. Only Shoko opens it: [how it works](docs/FORMAT.md) |
| rar | yes, also in parts and with a password | |
| tar, tar.gz, tar.xz, tar.bz2, gz, xz, bz2, zst | yes | |
| iso, cab, lzh | yes | |
| split archives (.7z.001, .zip.001) | yes | yes, zip, 7z, tar.zst and shoko in parts of any size |

## Speed

Seconds to pack / unpack, lower is better. NanaZip 7.0 at its default settings, size in brackets.

| | One 3 GB file | 120 videos (3 GB) | 30,000 small files (300 MB) |
|---|---|---|---|
| **Shoko Fast** | 1.1 / 1.2 (71%) | 1.3 / 0.8 | 1.2 / 4.5 (29%) |
| **Shoko zip** | 2.2 / 4.0 (78%) | 1.5 / 1.3 | 1.2 / 5.4 (59%) |
| NanaZip zip | 109 / 8.0 (77%) | 4.1 / 2.3 | 5.1 / 72 (63%) |
| **Shoko 7z** | 78 / 2.2 (68%) | 4.4 / 0.6 | 10 / 5.1 (1%) |
| NanaZip 7z | 97 / 2.5 (68%) | 40 / 3.3 | 23 / 63 (1%) |

One run on a Ryzen 9 9950X3D (16 cores, 94 GB) with Bitdefender on, using made-up test files. Shoko 7z on
small files is from 0.15.0, the rest from earlier. Try it yourself: `bench/run.ps1 -Scale 0.3`.

## More

`cargo build --locked --release -p shoko-app` builds the desktop app; the executable is `target/release/shoko-app.exe`.

The command-line tool (`cargo build --release -p shoko-cli`):

```
shoko zip     photos.zip photos
shoko 7z      photos.7z photos
shoko fast    photos.tar.zst photos
shoko pack    photos.shoko photos --strong
shoko pack    photos.shoko photos --repair-data
shoko repair  photos.shoko
shoko extract photos.zip
shoko list    photos.zip
shoko test    photos.zip
shoko add     photos.zip more.jpg
shoko delete  photos.zip photos/old.jpg
shoko rename  photos.zip photos/a.jpg photos/b.jpg
shoko mkdir   photos.zip photos/new
shoko convert photos.rar photos.7z
```

Zip, 7z, shoko and indexed `.tar.zst` archives can be changed: drop files on an open archive, rename or delete them,
and make folders. Drag files out of the window, or copy and paste them.

Space shows a picture or text file without unpacking it. Archives inside archives open with a click. Drop several
archives to unpack them all, each into its own folder. One click turns a rar or zip into a 7z.

The right-click menu unpacks one archive or many: here, into a folder named after each archive, or where you choose.
Other programs can name the folder themselves: `Shoko.exe --extract-into <folder> <archive>...`.

Folders on your PC have the basics too: rename, new folder, and delete, which goes to the Recycle Bin. "Delete
archive" does the same for the archive you have open.

The indexed `.tar.zst` is a normal `.tar.zst` to every other program.

Select several files by pulling a rectangle over them, starting on any empty space, also right beside a name. Ctrl
and Shift add to what is selected already, and Esc takes it back. The icon and the name drag the file itself.

Settings (the gear, or Ctrl+comma) has themes, defaults for new archives, updates, and a
list of what went wrong lately, which holds no names and stays on your PC.

`build-support/make-setup.ps1` builds `dist/Shoko-Setup.exe`. To release, raise the version in `Cargo.toml`, build, and
publish a GitHub release tagged `v1.2.3` with that file attached. Shoko looks for exactly that name.

- `crates/core`: the engine, no UI code
- `crates/app`: the window and the right-click actions
- `crates/shell`: dragging and copying files to other programs
- `crates/problems`: the list of what went wrong
- `crates/setup`: the installer and uninstaller
- `crates/look`: colours, fonts and controls shared by both
- `crates/cli`: the command-line tool
- `bench/run.ps1`: benchmark against NanaZip
- [SECURITY.md](SECURITY.md), [docs/LIBRARIES.md](docs/LIBRARIES.md)

## Part of the 生活 Suite

<a href="https://github.com/invictus-1/Seikatsu/releases/latest"><img src="https://raw.githubusercontent.com/invictus-1/Seikatsu/main/docs/banner.svg" width="100%" alt="Seikatsu: one home for the whole suite"></a>

Shoko is one of the apps in the 生活 Suite. [**Seikatsu**](https://github.com/invictus-1/Seikatsu/releases/latest) is the hub: pick the apps you want, install them together, and update them all from one window. [See the whole suite](https://github.com/invictus-1/Seikatsu).

## Licence

Shoko is free software under the [GPLv3](LICENSE) with [additional terms](ADDITIONAL-TERMS.md). Use it, change it and share
it. If you share it, include the source code, keep the credits, and don't pass it off as your own.

**Shoko is free, and this page is its only home.** If you paid someone for it, the money didn't go to the people who made it.
