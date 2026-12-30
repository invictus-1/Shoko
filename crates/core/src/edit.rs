// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Changing an archive. A complete new one is written beside it and only then takes its place, so
//! a failure at any point leaves the original as it was.

use crate::extract::{make_dir, unpack, web_mark};
use crate::own::Own;
use crate::parts::Parts;
use crate::sanitize::sanitize;
use crate::tidy::{Unfinished, turn};
use crate::zip::{Entry, Zip};
use crate::{Control, CreateOptions, CreateReport, Error, ExtractOptions, Format, Password, Result};
use crate::{create_7z, create_fast, create_shoko, create_zip, list, names, parts, platform, tarball};
use shoko_words::{fill, tr};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

const MAX32: u64 = u32::MAX as u64;
/// Marks the extra field that holds sizes too big for the normal ones.
const ZIP64: [u8; 2] = [1, 0];
/// And the one that holds the name once more, in UTF-8.
const UNICODE_PATH: [u8; 2] = [0x75, 0x70];

/// The flag for UTF-8 names, in the second byte of the flags.
const UTF8: u8 = 8;

type Make = fn(&Path, &[PathBuf], &CreateOptions, &Control) -> Result<CreateReport>;

#[derive(Debug, Clone, Default)]
pub struct Change {
    /// Cleaned paths with forward slashes. A folder takes its contents with it.
    pub remove: HashSet<String>,
    /// Files with the same name in the archive are replaced.
    pub add: Vec<PathBuf>,
    /// The folder in the archive that gets the new files. Empty for the top.
    pub folder: String,
    /// Makes an empty folder there.
    pub new_folder: Option<String>,
    /// The full path of a file or folder and its new one, which must be in the same place.
    pub rename: Option<(String, String)>,
}

/// One folder or file name, exactly as it would be saved.
fn clean_name(name: &str) -> Result<()> {
    let clean = sanitize(name).is_ok_and(|p| p.components() == [name]);
    if clean { Ok(()) } else { Err(Error::Unsupported(fill("the name \"{name}\"", &[("name", &name)]))) }
}

fn name_taken(name: &str) -> Error {
    Error::Unsupported(fill("using the name {name} twice", &[("name", &name)]))
}

impl Change {
    fn check(&self) -> Result<()> {
        if let Some((from, to)) = &self.rename {
            let split =
                |p: &str| p.rsplit_once('/').map_or((String::new(), p.to_owned()), |(d, n)| (d.into(), n.into()));
            let ((old, _), (new, name)) = (split(from), split(to));
            clean_name(&name)?;
            if old != new || from == to {
                return Err(Error::Unsupported(tr("moving files inside an archive").into()));
            }
        }
        self.new_folder.as_deref().map_or(Ok(()), clean_name)
    }

    /// What a cleaned path is called after the change, if that is different.
    fn renamed(&self, name: &str) -> Option<String> {
        let (from, to) = self.rename.as_ref()?;
        let rest = name.strip_prefix(from.as_str()).filter(|r| r.is_empty() || r.starts_with('/'))?;
        Some(format!("{to}{rest}"))
    }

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
struct Workplace(PathBuf, Unfinished);

impl Workplace {
    fn new(dir: &Path, what: &str, archive: &Path) -> Result<Workplace> {
        let path = make_dir(dir, &crate::tidy::work_name(what)?)?;
        let note = Unfinished::new(&path, Some(archive));
        Ok(Workplace(path, note))
    }
}

/// Changes when somebody else writes to the file.
fn stamp(path: &Path) -> Result<(u64, Option<std::time::SystemTime>)> {
    fs::metadata(path).map(|m| (m.len(), m.modified().ok())).map_err(|e| Error::io(path, e))
}

/// Windows may keep new data in memory for a while. A power cut must not find the old archive gone
/// and the new one not yet written.
fn flush(path: &Path) -> Result<()> {
    File::options().write(true).open(path).and_then(|f| f.sync_all()).map_err(|e| Error::io(path, e))
}

impl Drop for Workplace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn edit(archive: &Path, change: &Change, options: &ExtractOptions, control: &Control) -> Result<CreateReport> {
    change.check()?;
    let format = Format::detect(archive)?;
    if Format::is_cut(archive) {
        return Err(Error::Unsupported(tr("changing an archive in several parts").into()));
    }
    let real = fs::canonicalize(archive).map_err(|e| Error::io(archive, e))?;
    for input in &change.add {
        if fs::canonicalize(input).is_ok_and(|i| real.starts_with(i)) {
            return Err(Error::Unsupported(tr("adding an archive to itself").into()));
        }
    }
    let folder = match change.folder.as_str() {
        "" => String::new(),
        f => sanitize(f).map_err(|_| Error::Unsupported(tr("that folder name").into()))?.components().join("/"),
    };
    // Two changes at once would both start from the same archive, and the first would be lost.
    let _turn = turn(&real, control)?;
    let before = stamp(&real)?;
    let dir = real.parent().ok_or_else(|| Error::Unsupported(tr("invalid archive name").into()))?;
    let work = Workplace::new(dir, "changing", &real)?;
    let output = work.0.join(real.file_name().unwrap_or_default());
    let mut change = change.clone();
    if let Some(name) = &change.new_folder {
        let new = make_dir(&work.0, "new")?;
        work.1.made(&new);
        let empty = new.join(name);
        fs::create_dir(&empty).map_err(|e| Error::io(&empty, e))?;
        work.1.made(&empty);
        change.add.push(empty);
    }
    let change = &change;
    let mut create = CreateOptions { folder, ..Default::default() };
    let report = match format {
        Format::Zip => edit_zip(&real, &output, &work, change, create, options, control)?,
        Format::SevenZ => repack(&real, &output, &work, change, create, options, control, create_7z)?,
        Format::Shoko => {
            // Its repair data is made again as well, because the old one fits nothing any more.
            let own = Own::open(&real, options.password.as_ref(), &options.limits)?;
            (create.strong, create.repair) = (own.strong, own.repair);
            drop(own);
            repack(&real, &output, &work, change, create, options, control, create_shoko)?
        }
        // Other programs' tar files carry owners and permissions that repacking would lose.
        Format::Tar(c) if tarball::open_index(&real, c, &options.limits).is_some() => {
            repack(&real, &output, &work, change, create, options, control, create_fast)?
        }
        other => return Err(Error::Unsupported(fill("changing this kind of {type} file", &[("type", &other)]))),
    };
    // A downloaded archive stays marked as downloaded.
    if let Some(mark) = platform::read_web_mark(&real) {
        platform::write_web_mark(&output, &mark).map_err(|e| Error::io(archive, e))?;
    }
    flush(&output)?;
    work.1.finished(&output);
    let mut tries = platform::PATIENCE;
    loop {
        control.check()?;
        // Whoever keeps it busy may also be changing it, so look again after every wait.
        if stamp(&real)? != before {
            let why = tr("another program changed it in the meantime, so Shoko left it alone");
            return Err(Error::io(archive, std::io::Error::other(why)));
        }
        match fs::rename(&output, &real) {
            Err(_) if tries > 0 => tries -= 1,
            done => break done.map_err(|e| Error::io(archive, e))?,
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(CreateReport { output: archive.to_owned(), ..report })
}

/// The last file is gone. An empty archive would only confuse.
fn nothing_left() -> Error {
    Error::Unsupported(tr("an empty archive. Delete the archive itself instead").into())
}

/// Unpacks everything, changes it and packs it again.
#[allow(clippy::too_many_arguments)]
fn repack(
    archive: &Path,
    output: &Path,
    work: &Workplace,
    change: &Change,
    create: CreateOptions,
    options: &ExtractOptions,
    control: &Control,
    make: Make,
) -> Result<CreateReport> {
    let Unpacked { mut create, notes, all } = unpack_for(archive, work, create, options, control)?;
    // Whatever did not come out exactly would be renamed in the new archive.
    if let Some(why) = notes.first() {
        return Err(would_lose(why));
    }
    if let Some((_, dates)) = &mut create.base {
        *dates = dates.drain().map(|(name, date)| (change.renamed(&name).unwrap_or(name), date)).collect();
    }
    let base = create.base.as_ref().map_or(work.0.as_path(), |b| b.0.as_path());
    if let Some((from, to)) = &change.rename {
        let place = |p: &str| base.join(p.split('/').collect::<PathBuf>());
        // Only the case may change in a name that is there. Linux would take "A" beside "a".
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
        let beside = place(to).parent().and_then(|p| fs::read_dir(p).ok()).into_iter().flatten().flatten();
        let taken =
            fs::symlink_metadata(place(to)).is_ok() || beside.map(|f| name(&f.path())).any(|n| n == name(&place(to)));
        if from.to_lowercase() != to.to_lowercase() && taken {
            return Err(name_taken(to));
        }
        let moved = platform::rename(&place(from), &place(to), true, &mut { platform::PATIENCE });
        moved.map_err(|e| Error::io(&place(from), e))?;
        work.1.renamed(&place(from), &place(to));
    }
    for name in &change.remove {
        let Ok(name) = sanitize(name) else { continue };
        let path = base.join(name.components().iter().collect::<PathBuf>());
        let gone = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        gone.map_err(|e| Error::io(&path, e))?;
    }
    if change.add.is_empty() && fs::read_dir(base).map_err(|e| Error::io(base, e))?.next().is_none() {
        return Err(nothing_left());
    }
    create.taken = all.keys().map(|n| change.renamed(n).unwrap_or_else(|| n.clone()).to_lowercase()).collect();
    let made = make(output, &change.add, &create, control)?;
    let added: Vec<String> =
        change.add.iter().filter_map(|p| Some(p.canonicalize().ok()?.file_name()?.to_str()?.into())).collect();
    let added =
        added.into_iter().map(|n: String| if create.folder.is_empty() { n } else { format!("{}/{n}", create.folder) });
    let stays = all.into_iter().filter(|(name, _)| !change.removes(name));
    let stays = stays.map(|(name, size)| (change.renamed(&name).unwrap_or(name), size)).collect();
    complete(&made.output, &stays, &added.collect::<Vec<_>>(), &create, options, control)?;
    Ok(made)
}

/// Something may have taken a file away between unpacking and packing. An antivirus does that. So everything
/// that came out of the old archive has to be in the new one, before that takes its place.
fn complete(
    archive: &Path,
    stays: &HashMap<String, Option<u64>>,
    added: &[String],
    create: &CreateOptions,
    options: &ExtractOptions,
    control: &Control,
) -> Result<()> {
    let look =
        ExtractOptions { password: create.password.clone(), limits: options.limits.clone(), ..Default::default() };
    let there = list(archive, &look, control)?.entries;
    let there: HashMap<String, Option<u64>> = there
        .iter()
        .filter_map(|e| Some((sanitize(&e.name).ok()?.to_string(), (!e.is_dir).then_some(e.size))))
        .collect();
    let lower: HashSet<String> = there.keys().map(|n| n.to_lowercase()).collect();
    let added: Vec<String> = added.iter().map(|n| n.to_lowercase()).collect();
    // New files may take the place of old ones, and then have another size, or other capitals.
    let new = |name: &str| {
        added.iter().any(|a| name.strip_prefix(a.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('/')))
    };
    let fine = |(name, size): (&String, &Option<u64>)| {
        there.get(name) == Some(size) || Some(name.to_lowercase()).is_some_and(|n| new(&n) && lower.contains(&n))
    };
    match stays.iter().find(|s| !fine(*s)).map(|s| s.0).or_else(|| added.iter().find(|n| !lower.contains(*n))) {
        Some(name) => {
            Err(would_lose(&fill("{name} went missing on the way, maybe an antivirus took it", &[("name", name)])))
        }
        None => Ok(()),
    }
}

fn would_lose(why: &str) -> Error {
    Error::Unsupported(fill("changing this archive, part of it would be lost ({why})", &[("why", &why)]))
}

/// An archive that is about to be packed again.
struct Unpacked {
    create: CreateOptions,
    /// What was adjusted.
    notes: Vec<String>,
    /// Everything that came out.
    all: HashMap<String, Option<u64>>,
}

/// Unpacks everything to be packed again, with the same password.
fn unpack_for(
    archive: &Path,
    work: &Workplace,
    mut create: CreateOptions,
    options: &ExtractOptions,
    control: &Control,
) -> Result<Unpacked> {
    let entries = list(archive, options, control)?.entries;
    // A 7z with only folders or empty files has nothing to encrypt but its list.
    let open = ExtractOptions { password: None, ..options.clone() };
    let locked = |e| matches!(e, Error::Password { .. });
    if entries.iter().any(|e| e.encrypted) || list(archive, &open, control).is_err_and(locked) {
        create.password = Some(options.password.clone().ok_or(Error::Password { wrong: false })?);
    }
    let base = make_dir(&work.0, "contents")?;
    work.1.made(&base);
    let _held = platform::hold_folders(&base, false).map_err(|e| Error::io(&base, e))?;
    let everything = ExtractOptions { selection: None, ..options.clone() };
    let (report, made) =
        unpack(archive, Format::detect(archive)?, Some(&base), Some((&work.1, true)), &everything, control)?;
    if let Some(why) = report.problems.first() {
        return Err(would_lose(why));
    }
    control.bytes_done.store(0, Relaxed);
    let dates = entries.iter().filter(|e| e.is_dir).filter_map(|e| {
        let time = e.modified?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some((sanitize(&e.name).ok()?.components().join("/"), time.as_secs()))
    });
    create.base = Some((base, dates.collect()));
    Ok(Unpacked { create, notes: report.notes, all: made.all })
}

/// Packs the contents of an archive into a new one, which keeps its password. The old one stays.
pub fn convert(
    archive: &Path,
    output: &Path,
    make: Make,
    create: CreateOptions,
    options: &ExtractOptions,
    control: &Control,
) -> Result<CreateReport> {
    let archive = &Format::first_part(archive);
    let dir = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let work = Workplace::new(dir, "converting", archive)?;
    let Unpacked { create, notes, all } = unpack_for(archive, &work, create, options, control)?;
    let made = make(&work.0.join(output.file_name().unwrap_or_default()), &[], &create, control)?;
    complete(&made.output, &all, &[], &create, options, control)?;
    // One file, or all the parts of it.
    let parts = parts::pieces(&made.output)?;
    let place = |p: &PathBuf| dir.join(p.file_name().unwrap_or_default());
    let name = output.file_name().unwrap_or_default().to_string_lossy();
    let taken = parts.iter().map(place).find(|p| fs::symlink_metadata(p).is_ok());
    if let Some(taken) = taken.or_else(|| (parts.len() > 1 && parts::taken(dir, &name)).then(|| output.to_owned())) {
        return Err(Error::io(&taken, std::io::ErrorKind::AlreadyExists.into()));
    }
    let mark = web_mark(archive);
    for part in &parts {
        if let Some(mark) = &mark {
            platform::write_web_mark(part, mark).map_err(|e| Error::io(output, e))?;
        }
        flush(part)?;
        work.1.finished(part);
    }
    for (done, part) in parts.iter().enumerate() {
        if let Err(e) = platform::rename(part, &place(part), false, &mut { platform::PATIENCE }) {
            parts[..done].iter().for_each(|p| drop(fs::remove_file(place(p))));
            return Err(Error::io(&place(part), e));
        }
    }
    Ok(CreateReport { output: place(&made.output), notes, ..made })
}

/// Copies the packed data of every entry that stays as it is, so nothing is unpacked or recompressed.
fn edit_zip(
    archive: &Path,
    output: &Path,
    work: &Workplace,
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
        // An empty folder has nothing to protect.
        if change.add.len() > usize::from(change.new_folder.is_some()) && old.entries.iter().any(|e| e.info.encrypted) {
            let password: &Password = options.password.as_ref().ok_or(Error::Password { wrong: false })?;
            old.try_password(Some(password), |_| true)?;
            create.password = Some(password.clone());
        }
        for name in old.entries.iter().filter_map(|e| sanitize(&e.info.name).ok()) {
            let name = name.to_string().to_lowercase();
            create.taken.extend(name.match_indices('/').map(|(i, _)| name[..i].to_owned()));
            create.taken.insert(name);
        }
        let path = work.0.join("added.zip");
        report = create_zip(&path, &change.add, &create, control)?;
        work.1.finished(&path);
        new = Some(Zip::open(&path, options.encoding, &options.limits)?);
    }
    let clean = |name: &str| sanitize(name).map(|p| p.components().join("/")).ok();
    let key = |name: &str| clean(name).map(|n| n.to_lowercase());
    let files = |z: &Zip| -> Vec<String> {
        z.entries.iter().filter(|e| !e.info.is_dir).filter_map(|e| key(&e.info.name)).collect()
    };
    // A name the list shows twice does not say which one is meant.
    let from = change.rename.as_ref().map(|r| &r.0);
    let gone: HashSet<String> = change.remove.iter().chain(from).map(|n| n.to_lowercase()).collect();
    let mut there = HashSet::new();
    for name in old.entries.iter().filter_map(|e| key(&e.info.name)) {
        there.extend(name.match_indices('/').map(|(i, _)| name[..i].to_owned()));
        there.insert(name);
    }
    if let Some(name) = gone.iter().find(|n| !there.contains(*n)) {
        return Err(Error::Unsupported(fill("changing {name}, it is not in the archive", &[("name", &name)])));
    }
    let mut seen = HashSet::new();
    if let Some(name) = files(&old).into_iter().find(|n| gone.contains(n) && !seen.insert(n.clone())) {
        return Err(Error::Unsupported(fill("changing {name}, the archive has it twice", &[("name", &name)])));
    }
    if let Some((from, to)) = &change.rename {
        let (from, to) = (from.to_lowercase(), to.to_lowercase());
        let inside = format!("{to}/");
        let names = || old.entries.iter().filter_map(|e| key(&e.info.name));
        if from != to && names().any(|n| n == to || n.starts_with(&inside)) {
            return Err(name_taken(&to));
        }
    }
    if let Some(new) = &new {
        let left: Vec<String> =
            old.entries.iter().filter_map(|e| clean(&e.info.name).filter(|n| !change.removes(n))).collect();
        let left: Vec<String> = left.into_iter().map(|n| n.to_lowercase()).collect();
        let (old_files, new_files) = (files(&old), files(new));
        let new_names: Vec<String> = new.entries.iter().filter_map(|e| key(&e.info.name)).collect();
        let inside = |names: &[String], files: &[String]| {
            let files: HashSet<&str> = files.iter().map(String::as_str).collect();
            names.iter().any(|n| n.match_indices('/').any(|(i, _)| files.contains(&n[..i])))
        };
        let folders: HashSet<String> =
            old.entries.iter().filter(|e| e.info.is_dir).filter_map(|e| key(&e.info.name)).collect();
        if inside(&left, &new_files)
            || inside(&new_names, &old_files)
            || new_files.iter().any(|f| folders.contains(f))
            || new
                .entries
                .iter()
                .filter(|e| e.info.is_dir)
                .filter_map(|e| key(&e.info.name))
                .any(|f| old_files.contains(&f))
        {
            return Err(Error::Unsupported(tr("replacing a folder with a file, or the other way round").into()));
        }
    }
    let replaced: HashSet<String> = new.iter().flat_map(|z| &z.entries).filter_map(|e| key(&e.info.name)).collect();
    let stays = |name: &str| clean(name).is_none_or(|n| !change.removes(&n) && !replaced.contains(&n.to_lowercase()));

    let mut out = Merge::new(output, control)?;
    control.bytes_done.store(0, Relaxed);
    let size = |z: &Zip| z.entries.iter().filter_map(|e| e.info.packed).fold(0, u64::saturating_add);
    control.bytes_total.store(size(&old).saturating_add(new.as_ref().map_or(0, size)), Relaxed);
    out.copy(&old, stays, |name| clean(name).and_then(|n| change.renamed(&n)))?;
    if let Some(new) = &new {
        out.copy(new, |_| true, |_| None)?;
    }
    if out.entries == 0 {
        return Err(nothing_left());
    }
    let entries = out.entries;
    out.finish(&old.comment()?)?;
    // Read back before it replaces anything.
    if Zip::open(output, options.encoding, &options.limits)?.entries.len() as u64 != entries {
        return Err(Error::Corrupt(tr("the changed archive did not pass its check").into()));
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

/// The extra fields of an entry, without one kind.
fn fields(mut all: &[u8], but: [u8; 2]) -> Vec<u8> {
    let mut fields = Vec::new();
    while let Some((&[a, b, c, d], tail)) = all.split_first_chunk() {
        let Some((_, after)) = tail.split_at_checked(usize::from(u16::from_le_bytes([c, d]))) else { break };
        if [a, b] != but {
            fields.extend(&all[..all.len() - after.len()]);
        }
        all = after;
    }
    fields
}

fn short_len(data: &[u8]) -> Result<[u8; 2]> {
    let len = u16::try_from(data.len()).map_err(|_| Error::corrupt(tr("a name or extra field is too long")))?;
    Ok(len.to_le_bytes())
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

    fn copy(
        &mut self,
        zip: &Zip,
        stays: impl Fn(&str) -> bool,
        renamed: impl Fn(&str) -> Option<String>,
    ) -> Result<()> {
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
                return Err(Error::Corrupt(tr("an entry runs into the next one").into()));
            }
            let moved = self.at;
            let mut from = e.offset;
            let name = renamed(&e.info.name).map(|n| if e.info.is_dir { n + "/" } else { n });
            if let Some(name) = &name {
                from += self.header(file, e, name)?;
            }
            let stop = next.min(data_end + if e.streamed { 24 } else { 0 });
            while from < stop {
                self.control.check()?;
                let n = (stop - from).min(buf.len() as u64) as usize;
                file.read_exact_at(&mut buf[..n], from).map_err(Error::corrupt)?;
                self.write(&buf[..n])?;
                self.control.bytes_done.fetch_add(n as u64, Relaxed);
                from += n as u64;
            }
            self.record(file, e, moved, name)?;
            self.entries += 1;
        }
        Ok(())
    }

    /// Writes the small header in front of the data with another name. Returns how long the old one was.
    fn header(&mut self, file: &Parts, e: &Entry, name: &str) -> Result<u64> {
        let mut head = [0; 30];
        file.read_exact_at(&mut head, e.offset).map_err(Error::corrupt)?;
        let len = |at: usize| u64::from(u16::from_le_bytes([head[at], head[at + 1]]));
        let (old_name, old_extra) = (len(26), len(28));
        let mut extra = vec![0; old_extra as usize];
        file.read_exact_at(&mut extra, e.offset + 30 + old_name).map_err(Error::corrupt)?;
        let extra = fields(&extra, UNICODE_PATH);
        head[7] |= UTF8;
        head[26..28].copy_from_slice(&short_len(name.as_bytes())?);
        head[28..30].copy_from_slice(&short_len(&extra)?);
        self.write(&head)?;
        self.write(name.as_bytes())?;
        self.write(&extra)?;
        Ok(30 + old_name + old_extra)
    }

    /// The entry's line in the file list, unchanged except for its name and where its data now is.
    fn record(&mut self, file: &Parts, e: &Entry, moved: u64, new_name: Option<String>) -> Result<()> {
        let mut head = [0; 46];
        file.read_exact_at(&mut head, e.record).map_err(Error::corrupt)?;
        let len = |at: usize| usize::from(u16::from_le_bytes([head[at], head[at + 1]]));
        let (name, extra) = (len(28), len(30));
        let mut rest = vec![0; name + extra + len(32)];
        file.read_exact_at(&mut rest, e.record + 46).map_err(Error::corrupt)?;

        let (size, packed) = (e.info.size, e.info.packed.unwrap_or(0));
        let big: Vec<u8> =
            [size, packed, moved].iter().filter(|&&n| n >= MAX32).flat_map(|n| n.to_le_bytes()).collect();
        let mut more = Vec::new();
        if !big.is_empty() {
            more.extend(ZIP64);
            more.extend((big.len() as u16).to_le_bytes());
            more.extend(big);
        }
        more.extend(fields(&rest[name..name + extra], ZIP64));
        let (mut name, mut comment) = (rest[..name].to_vec(), rest[name + extra..].to_vec());
        if let Some(new) = new_name {
            // The UTF-8 label counts for the comment too.
            if head[9] & UTF8 == 0 {
                comment = names::decode(&comment, names::NameEncoding::Auto).into_bytes();
            }
            head[9] |= UTF8;
            name = new.into_bytes();
            more = fields(&more, UNICODE_PATH);
            head[28..30].copy_from_slice(&short_len(&name)?);
            head[32..34].copy_from_slice(&short_len(&comment)?);
        }
        head[20..24].copy_from_slice(&short(packed));
        head[24..28].copy_from_slice(&short(size));
        head[30..32].copy_from_slice(&short_len(&more)?);
        head[34..36].fill(0);
        head[42..46].copy_from_slice(&short(moved));
        self.directory.extend(head);
        self.directory.extend(name);
        self.directory.extend(more);
        self.directory.extend(comment);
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
