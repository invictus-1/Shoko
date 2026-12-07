//! Changing an archive. A complete new one is written beside it and only then takes its place, so
//! a failure at any point leaves the original as it was.

use crate::extract::make_dir;
use crate::platform::read_exact_at;
use crate::sanitize::sanitize;
use crate::zip::{Entry, Zip};
use crate::{Control, CreateOptions, CreateReport, Destination, Error, ExtractOptions, Format, Password, Result};
use crate::{create_7z, create_fast, create_zip, extract, list, platform, tarball};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

const MAX32: u64 = u32::MAX as u64;
/// Marks the extra field that holds sizes too big for the normal ones.
const ZIP64: [u8; 2] = [1, 0];

#[derive(Debug, Clone, Default)]
pub struct Change {
    /// Cleaned paths with forward slashes. A folder takes its contents with it.
    pub remove: HashSet<String>,
    /// Files with the same name in the archive are replaced.
    pub add: Vec<PathBuf>,
    /// The folder in the archive that gets the new files. Empty for the top.
    pub folder: String,
}

impl Change {
    fn removes(&self, name: &str) -> bool {
        let mut at = name;
        loop {
            if self.remove.contains(at) {
                return true;
            }
            let Some((parent, _)) = at.rsplit_once('/') else { return false };
            at = parent;
        }
    }
}

/// Deleted with everything in it when the work ends, however it ends.
struct Workplace(PathBuf);

impl Drop for Workplace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn edit(archive: &Path, change: &Change, options: &ExtractOptions, control: &Control) -> Result<CreateReport> {
    let format = Format::detect(archive)?;
    let real = fs::canonicalize(archive).map_err(|e| Error::io(archive, e))?;
    for input in &change.add {
        if fs::canonicalize(input).is_ok_and(|i| real.starts_with(i)) {
            return Err(Error::Unsupported("adding an archive to itself".into()));
        }
    }
    let folder = match change.folder.as_str() {
        "" => String::new(),
        f => sanitize(f).map_err(|_| Error::Unsupported("that folder name".into()))?.components().join("/"),
    };
    let dir = real.parent().ok_or_else(|| Error::Unsupported("invalid archive name".into()))?;
    let work = Workplace(make_dir(dir, &format!(".changing-{}", std::process::id()))?);
    let output = work.0.join(real.file_name().unwrap_or_default());
    let create = CreateOptions { folder, ..Default::default() };
    let report = match format {
        Format::Zip => edit_zip(&real, &output, &work.0, change, create, options, control)?,
        Format::SevenZ => repack(&real, &output, &work.0, change, create, options, control, create_7z)?,
        // Other programs' tar files carry owners and permissions that repacking would lose.
        Format::Tar(c) if tarball::open_index(&real, c, &options.limits).is_some() => {
            repack(&real, &output, &work.0, change, create, options, control, create_fast)?
        }
        other => return Err(Error::Unsupported(format!("changing this kind of {other} file"))),
    };
    // A downloaded archive stays marked as downloaded.
    if let Some(mark) = platform::read_web_mark(&real) {
        platform::write_web_mark(&output, &mark).map_err(|e| Error::io(archive, e))?;
    }
    control.check()?;
    fs::rename(&output, &real).map_err(|e| Error::io(archive, e))?;
    Ok(CreateReport { output: archive.to_owned(), ..report })
}

/// The last file is gone. An empty archive would only confuse.
fn nothing_left() -> Error {
    Error::Unsupported("an empty archive. Delete the archive itself instead".into())
}

/// Unpacks everything, changes it and packs it again.
#[allow(clippy::too_many_arguments)]
fn repack(
    archive: &Path,
    output: &Path,
    work: &Path,
    change: &Change,
    mut create: CreateOptions,
    options: &ExtractOptions,
    control: &Control,
    make: fn(&Path, &[PathBuf], &CreateOptions, &Control) -> Result<CreateReport>,
) -> Result<CreateReport> {
    let entries = list(archive, options, control)?.entries;
    if entries.iter().any(|e| e.encrypted) {
        create.password = Some(options.password.clone().ok_or(Error::Password { wrong: false })?);
    }
    let base = make_dir(work, "contents")?;
    let all = ExtractOptions { destination: Destination::Direct, selection: None, ..options.clone() };
    let report = extract(archive, &base, &all, control)?;
    // Whatever did not come out exactly would be lost or renamed in the new archive.
    if let Some(why) = report.problems.iter().chain(&report.notes).next() {
        return Err(Error::Unsupported(format!("changing this archive, part of it would be lost ({why})")));
    }
    for name in &change.remove {
        let Ok(name) = sanitize(name) else { continue };
        let path = base.join(name.components().iter().collect::<PathBuf>());
        let gone = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        gone.map_err(|e| Error::io(&path, e))?;
    }
    if change.add.is_empty() && fs::read_dir(&base).map_err(|e| Error::io(&base, e))?.next().is_none() {
        return Err(nothing_left());
    }
    control.bytes_done.store(0, Relaxed);
    let dates = entries.iter().filter(|e| e.is_dir).filter_map(|e| {
        let time = e.modified?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some((sanitize(&e.name).ok()?.components().join("/"), time.as_secs()))
    });
    create.base = Some((base, dates.collect()));
    make(output, &change.add, &create, control)
}

/// Copies the packed data of every entry that stays as it is, so nothing is unpacked or recompressed.
fn edit_zip(
    archive: &Path,
    output: &Path,
    work: &Path,
    change: &Change,
    mut create: CreateOptions,
    options: &ExtractOptions,
    control: &Control,
) -> Result<CreateReport> {
    let old = Zip::open(archive, options.encoding, &options.limits)?;
    old.reject_overlaps()?;
    let mut report = CreateReport::default();
    let mut new = None;
    if !change.add.is_empty() {
        if old.entries.iter().any(|e| e.info.encrypted) {
            let password: &Password = options.password.as_ref().ok_or(Error::Password { wrong: false })?;
            old.try_password(Some(password), |_| true)?;
            create.password = Some(password.clone());
        }
        let path = work.join("added.zip");
        report = create_zip(&path, &change.add, &create, control)?;
        new = Some(Zip::open(&path, options.encoding, &options.limits)?);
    }
    let clean = |name: &str| sanitize(name).map(|p| p.components().join("/")).ok();
    let key = |name: &str| clean(name).map(|n| n.to_lowercase());
    let files = |z: &Zip| -> Vec<String> {
        z.entries.iter().filter(|e| !e.info.is_dir).filter_map(|e| key(&e.info.name)).collect()
    };
    // A name the list shows twice does not say which one is meant.
    let gone: HashSet<String> = change.remove.iter().map(|n| n.to_lowercase()).collect();
    let mut seen = HashSet::new();
    if let Some(name) = files(&old).into_iter().find(|n| gone.contains(n) && !seen.insert(n.clone())) {
        return Err(Error::Unsupported(format!("deleting {name}, the archive has it twice")));
    }
    if let Some(new) = &new {
        let left: Vec<String> =
            old.entries.iter().filter_map(|e| clean(&e.info.name).filter(|n| !change.removes(n))).collect();
        let left: Vec<String> = left.into_iter().map(|n| n.to_lowercase()).collect();
        let (old_files, new_files) = (files(&old), files(new));
        let inside = |names: &[String], files: &[String]| {
            let files: HashSet<&str> = files.iter().map(String::as_str).collect();
            names.iter().any(|n| n.match_indices('/').any(|(i, _)| files.contains(&n[..i])))
        };
        let folders: HashSet<String> =
            old.entries.iter().filter(|e| e.info.is_dir).filter_map(|e| key(&e.info.name)).collect();
        if inside(&left, &new_files) || inside(&new_files, &old_files) || new_files.iter().any(|f| folders.contains(f))
        {
            return Err(Error::Unsupported("replacing a folder with a file, or the other way round".into()));
        }
    }
    let replaced: HashSet<String> = new.iter().flat_map(|z| &z.entries).filter_map(|e| key(&e.info.name)).collect();
    let stays = |name: &str| clean(name).is_none_or(|n| !change.removes(&n) && !replaced.contains(&n.to_lowercase()));

    let mut out = Merge::new(output, control)?;
    control.bytes_done.store(0, Relaxed);
    let size = |z: &Zip| z.entries.iter().filter_map(|e| e.info.packed).fold(0, u64::saturating_add);
    control.bytes_total.store(size(&old).saturating_add(new.as_ref().map_or(0, size)), Relaxed);
    out.copy(&old, stays)?;
    if let Some(new) = &new {
        out.copy(new, |_| true)?;
    }
    if out.entries == 0 {
        return Err(nothing_left());
    }
    let entries = out.entries;
    out.finish(&old.comment()?)?;
    // Read back before it replaces anything.
    if Zip::open(output, options.encoding, &options.limits)?.entries.len() as u64 != entries {
        return Err(Error::Corrupt("the changed archive did not pass its check".into()));
    }
    report.bytes_out = fs::metadata(output).map_err(|e| Error::io(output, e))?.len();
    Ok(report)
}

struct Merge<'a> {
    path: &'a Path,
    control: &'a Control,
    out: BufWriter<File>,
    at: u64,
    entries: u64,
    directory: Vec<u8>,
}

/// A 32-bit field, or all ones when the real value is in the ZIP64 field.
fn short(n: u64) -> [u8; 4] {
    u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes()
}

impl<'a> Merge<'a> {
    fn new(path: &'a Path, control: &'a Control) -> Result<Merge<'a>> {
        let file = File::create_new(path).map_err(|e| Error::io(path, e))?;
        let out = BufWriter::with_capacity(1 << 20, file);
        Ok(Merge { path, control, out, at: 0, entries: 0, directory: Vec::new() })
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.at += data.len() as u64;
        self.out.write_all(data).map_err(|e| Error::io(self.path, e))
    }

    fn copy(&mut self, zip: &Zip, stays: impl Fn(&str) -> bool) -> Result<()> {
        let (file, end) = (&zip.file, zip.directory);
        let mut starts: Vec<u64> = zip.entries.iter().map(|e| e.offset).collect();
        starts.push(end);
        starts.sort_unstable();
        let mut buf = vec![0; 256 << 10];
        for e in zip.entries.iter().filter(|e| stays(&e.info.name)) {
            self.control.set_current(&e.info.name);
            // Header, packed data, and the sizes some programs write behind the data. Those have no
            // fixed length, but never reach the next entry.
            let next = starts[starts.partition_point(|&s| s <= e.offset).min(starts.len() - 1)];
            let data_end = zip.data_end(e)?;
            if e.offset >= data_end || data_end > next {
                return Err(Error::Corrupt("an entry runs into the next one".into()));
            }
            let moved = self.at;
            let mut from = e.offset;
            let stop = next.min(data_end + if e.streamed { 24 } else { 0 });
            while from < stop {
                self.control.check()?;
                let n = (stop - from).min(buf.len() as u64) as usize;
                read_exact_at(file, &mut buf[..n], from).map_err(Error::corrupt)?;
                self.write(&buf[..n])?;
                self.control.bytes_done.fetch_add(n as u64, Relaxed);
                from += n as u64;
            }
            self.record(file, e, moved)?;
            self.entries += 1;
        }
        Ok(())
    }

    /// The entry's line in the file list, unchanged except for where its data now is.
    fn record(&mut self, file: &File, e: &Entry, moved: u64) -> Result<()> {
        let mut head = [0; 46];
        read_exact_at(file, &mut head, e.record).map_err(Error::corrupt)?;
        let len = |at: usize| usize::from(u16::from_le_bytes([head[at], head[at + 1]]));
        let (name, extra) = (len(28), len(30));
        let mut rest = vec![0; name + extra + len(32)];
        read_exact_at(file, &mut rest, e.record + 46).map_err(Error::corrupt)?;

        let (size, packed) = (e.info.size, e.info.packed.unwrap_or(0));
        let big: Vec<u8> =
            [size, packed, moved].iter().filter(|&&n| n >= MAX32).flat_map(|n| n.to_le_bytes()).collect();
        let mut fields = Vec::new();
        if !big.is_empty() {
            fields.extend(ZIP64);
            fields.extend((big.len() as u16).to_le_bytes());
            fields.extend(big);
        }
        let mut old = &rest[name..name + extra];
        while let Some((&[a, b, c, d], tail)) = old.split_first_chunk() {
            let Some((_, after)) = tail.split_at_checked(usize::from(u16::from_le_bytes([c, d]))) else { break };
            if [a, b] != ZIP64 {
                fields.extend(&old[..old.len() - after.len()]);
            }
            old = after;
        }
        let count = u16::try_from(fields.len()).map_err(|_| Error::corrupt("too many extra fields"))?;
        head[20..24].copy_from_slice(&short(packed));
        head[24..28].copy_from_slice(&short(size));
        head[30..32].copy_from_slice(&count.to_le_bytes());
        head[34..36].fill(0);
        head[42..46].copy_from_slice(&short(moved));
        self.directory.extend(head);
        self.directory.extend(&rest[..name]);
        self.directory.extend(fields);
        self.directory.extend(&rest[name + extra..]);
        Ok(())
    }

    fn finish(mut self, comment: &[u8]) -> Result<()> {
        let (start, directory, n) = (self.at, std::mem::take(&mut self.directory), self.entries);
        self.write(&directory)?;
        let size = directory.len() as u64;
        if n >= 0xFFFF || start >= MAX32 || size >= MAX32 {
            let at = self.at;
            let mut end = b"PK\x06\x06".to_vec();
            end.extend(44u64.to_le_bytes());
            end.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            end.extend([n, n, size, start].iter().flat_map(|n| n.to_le_bytes()));
            end.extend(b"PK\x06\x07\0\0\0\0");
            end.extend(at.to_le_bytes());
            end.extend(1u32.to_le_bytes());
            self.write(&end)?;
        }
        let count = u16::try_from(n).unwrap_or(u16::MAX).to_le_bytes();
        let mut end = b"PK\x05\x06\0\0\0\0".to_vec();
        end.extend([count, count].concat());
        end.extend([short(size), short(start)].concat());
        end.extend((comment.len() as u16).to_le_bytes());
        end.extend(comment);
        self.write(&end)?;
        self.out.flush().map_err(|e| Error::io(self.path, e))
    }
}
