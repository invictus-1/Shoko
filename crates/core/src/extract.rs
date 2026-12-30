// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

use crate::guard::guard;
use crate::names::NameEncoding;
use crate::output::{BUFFER, Conflict, Made, Output, Report, Selection, numbered};
use crate::pipeline::decoder_crashed;
use crate::platform::PATIENCE;
use crate::sanitize::sanitize;
use crate::secret::Password;
use crate::tidy::Unfinished;
use crate::{
    Clash, Control, Error, Format, Limits, Result, cab::Cab, iso::Iso, lzh::Lzh, own::Own, own::repair, rar::Rar,
    sevenz::SevenZ, zip::Zip,
};
use crate::{platform, tarball};
use shoko_words::{fill, tr};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
pub struct EntryInfo {
    pub name: String,
    pub size: u64,
    pub packed: Option<u64>,
    pub modified: Option<SystemTime>,
    pub is_dir: bool,
    pub encrypted: bool,
}

impl EntryInfo {
    /// Local time as `2026-12-06 14:05`, or nothing if the archive does not say.
    pub fn modified_text(&self) -> String {
        let time = self.modified.and_then(|t| jiff::Timestamp::try_from(t).ok());
        time.map_or_else(String::new, |t| {
            let d = jiff::tz::TimeZone::system().to_datetime(t);
            format!("{:04}-{:02}-{:02} {:02}:{:02}", d.year(), d.month(), d.day(), d.hour(), d.minute())
        })
    }
}

/// A date and time as MS-DOS packed them, in the local time of whoever made the archive.
pub(crate) fn dos_time(date: u16, time: u16) -> Option<SystemTime> {
    let part = |n: u16, shift: u16, bits: u16| ((n >> shift) & ((1 << bits) - 1)) as i8;
    let (year, month, day) = ((date >> 9) as i16 + 1980, part(date, 5, 4), part(date, 0, 5));
    let (hour, minute, second) = (part(time, 11, 5), part(time, 5, 6), part(time, 0, 5) * 2);
    let local = jiff::civil::DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
    jiff::tz::TimeZone::system().to_timestamp(local).ok()?.try_into().ok()
}

#[derive(Debug)]
pub struct Listing {
    pub format: Format,
    /// True when listing did not require unpacking the whole archive.
    pub instant: bool,
    /// Whether `edit` can change it.
    pub editable: bool,
    pub entries: Vec<EntryInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Destination {
    /// One top-level folder in the archive is used as is; anything else gets its own folder.
    #[default]
    Smart,
    /// Always a folder named after the archive, whatever is in it.
    Own,
    /// Straight into the given folder.
    Direct,
}

#[derive(Debug, Clone, Default)]
pub struct ExtractOptions {
    pub destination: Destination,
    pub conflict: Conflict,
    pub encoding: NameEncoding,
    pub password: Option<Password>,
    /// `None` unpacks everything.
    pub selection: Option<Selection>,
    pub limits: Limits,
}

/// All parts of the archive together.
fn size_of(path: &Path) -> Result<u64> {
    let size = |p: PathBuf| fs::metadata(&p).map(|m| m.len()).map_err(|e| Error::io(&p, e));
    Format::all_parts(path).into_iter().map(size).try_fold(0u64, |sum, n| Ok(sum.saturating_add(n?)))
}

pub fn list(archive: &Path, options: &ExtractOptions, control: &Control) -> Result<Listing> {
    guard(|| read_list(archive, options, control)).unwrap_or_else(|| Err(decoder_crashed()))
}

fn read_list(archive: &Path, options: &ExtractOptions, control: &Control) -> Result<Listing> {
    let archive = &Format::first_part(archive);
    let format = Format::detect(archive)?;
    let limits = &options.limits;
    let (instant, entries) = match format {
        Format::Zip => {
            let zip = Zip::open(archive, options.encoding, limits)?;
            (true, zip.entries.into_iter().map(|e| e.info).collect())
        }
        Format::SevenZ => (true, SevenZ::open(archive, options.password.as_ref(), limits)?.list()),
        Format::Rar => (true, Rar::open(archive, options.password.as_ref(), options.encoding, limits)?.list()),
        Format::Iso => (true, Iso::open(archive, options.encoding, limits, control)?.list()),
        Format::Cab => (true, Cab::open(archive, options.encoding, limits)?.list()),
        Format::Lzh => (true, Lzh::open(archive, options.encoding, limits)?.list()),
        Format::Shoko => (true, Own::open(archive, options.password.as_ref(), limits)?.list()),
        Format::Tar(c) => match tarball::open_index(archive, c, limits) {
            Some((_, index)) => (true, index.items.iter().map(EntryInfo::from).collect()),
            None => {
                let stream = tarball::open_stream(archive, c)?;
                (false, tarball::list_stream(stream, options.encoding, limits, control)?)
            }
        },
        Format::Single(_) => {
            let packed = Some(size_of(archive)?);
            let name = Format::stem(archive);
            (true, vec![EntryInfo { name, size: 0, packed, modified: None, is_dir: false, encrypted: false }])
        }
    };
    let editable = !Format::is_cut(archive)
        && match format {
            Format::Zip | Format::SevenZ | Format::Shoko => true,
            // Only the kind Shoko makes: it has an index.
            Format::Tar(_) => instant,
            _ => false,
        };
    Ok(Listing { format, instant, editable, entries })
}

/// Reads and verifies everything without writing anything.
pub fn test(archive: &Path, options: &ExtractOptions, control: &Control) -> Result<Report> {
    let archive = &Format::first_part(archive);
    let format = Format::detect(archive)?;
    let (mut report, _) = unpack(archive, format, None, None, options, control)?;
    // Nobody would notice that the repair data is damaged before it is needed.
    if format == Format::Shoko && report.problems.is_empty() && repair::is_whole(archive, control)? == Some(false) {
        report.repairable = true;
        report.problems.push(tr("The files are fine, but the repair data is damaged. Repairing makes it new.").into());
    }
    Ok(report)
}

pub fn extract(archive: &Path, into: &Path, options: &ExtractOptions, control: &Control) -> Result<Report> {
    let archive = &Format::first_part(archive);
    let format = Format::detect(archive)?;
    let _held = platform::hold_folders(into, true).map_err(|e| Error::io(into, e))?;
    let direct = match options.destination {
        Destination::Direct => true,
        Destination::Smart => matches!(format, Format::Single(_)),
        Destination::Own => false,
    };
    // Unpack into a private folder first, then look at what came out. This works for every
    // format without reading the archive twice, and a job that stops leaves nothing behind.
    let work = make_dir(into, &crate::tidy::work_name("unpacking")?)?;
    let note = Unfinished::new(&work, Some(archive));
    match unpack(archive, format, Some(&work), Some((&note, false)), options, control) {
        Ok((mut report, made)) => {
            let keep = (options.conflict != Conflict::Rename).then(|| own_files(archive));
            let rule = Rule {
                conflict: options.conflict,
                keep,
                numbered: made.numbered,
                tries: Cell::new(PATIENCE * 4),
                control,
            };
            let done = if direct {
                join(&work, into, &rule, &mut report).map(|()| into.to_owned())
            } else {
                let own = options.destination == Destination::Own;
                settle(&work, into, &Format::stem(archive), own, &rule, &mut report)
            };
            report.output = match done {
                Ok(place) => place,
                Err(Error::Cancelled) => {
                    let _ = fs::remove_dir_all(&work);
                    return Err(Error::Cancelled);
                }
                Err(e) => {
                    // Everything came out right, so this is the person's now.
                    if work.exists() {
                        note.give_up();
                    }
                    return Err(still_in(&work, e));
                }
            };
            Ok(report)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&work);
            Err(e)
        }
    }
}

/// Says where the files are that could not get to their place.
fn still_in(work: &Path, e: Error) -> Error {
    let work = std::path::absolute(work).unwrap_or_else(|_| work.to_owned());
    let stay = |why: String| {
        let with: [(&str, &dyn std::fmt::Display); 2] = [("folder", &work.display()), ("why", &why)];
        fill("the unpacked files are still in {folder}, because of this: {why}", &with)
    };
    match e {
        _ if !work.exists() => e,
        Error::Io { context, source } => Error::Io { context: stay(context), source },
        Error::Unsupported(why) => Error::Unsupported(stay(why)),
        e => e,
    }
}

/// The "downloaded" marker. One part that has it is enough.
pub(crate) fn web_mark(archive: &Path) -> Option<Vec<u8>> {
    Format::all_parts(archive).iter().find_map(|p| platform::read_web_mark(p))
}

/// Into a folder that nobody else uses. The note in `list` lists everything that came
/// out. With `true`, that is returned as well.
pub(crate) fn unpack(
    archive: &Path,
    format: Format,
    into: Option<&Path>,
    list: Option<(&Unfinished, bool)>,
    options: &ExtractOptions,
    control: &Control,
) -> Result<(Report, Made)> {
    let _root = into.map(|d| platform::hold(d).map_err(|e| Error::io(d, e))).transpose()?;
    let mark = into.and_then(|_| web_mark(archive));
    let mut out = Output::new(into, mark, options, control, size_of(archive)?)?;
    if let Some((note, all)) = list {
        out.keep_list(note, all);
    }
    guard(|| read_into(&out, archive, format, options)).unwrap_or_else(|| Err(decoder_crashed()))?;
    Ok(out.into_report())
}

/// The start of one file in an archive, kept in memory, and whether that is all of it.
/// `options.selection` says which file.
pub fn peek(archive: &Path, most: usize, options: &ExtractOptions, control: &Control) -> Result<(Vec<u8>, bool)> {
    let archive = &Format::first_part(archive);
    let format = Format::detect(archive)?;
    let mut out = Output::new(None, None, options, control, size_of(archive)?)?;
    out.capture(most);
    // Stops itself as soon as it has enough, which looks like being cancelled.
    let result = read_into(&out, archive, format, options);
    let problem = out.first_problem();
    match (out.captured(), result, problem) {
        (Some(data), ..) => Ok(data),
        (None, Err(e), _) => Err(e),
        (None, Ok(()), Some(why)) => Err(Error::Unsupported(why)),
        (None, Ok(()), None) => Ok((Vec::new(), true)),
    }
}

fn read_into(out: &Output, archive: &Path, format: Format, options: &ExtractOptions) -> Result<()> {
    let limits = &options.limits;
    match format {
        Format::Zip => Zip::open(archive, options.encoding, limits)?.extract(options.password.as_ref(), out)?,
        Format::SevenZ => SevenZ::open(archive, options.password.as_ref(), limits)?.extract(out)?,
        Format::Rar => Rar::open(archive, options.password.as_ref(), options.encoding, limits)?.extract(out, limits)?,
        Format::Iso => Iso::open(archive, options.encoding, limits, out.control)?.extract(out)?,
        Format::Cab => Cab::open(archive, options.encoding, limits)?.extract(out)?,
        Format::Lzh => Lzh::open(archive, options.encoding, limits)?.extract(out)?,
        Format::Shoko => Own::open(archive, options.password.as_ref(), limits)?.extract(out)?,
        Format::Tar(c) => match tarball::open_index(archive, c, limits) {
            Some((file, index)) => tarball::extract_indexed(&file, &index, out)?,
            None => tarball::extract_stream(archive, c, options.encoding, limits, out)?,
        },
        Format::Single(c) => {
            let name = Format::stem(archive);
            if let Some(path) = out.accept(&name, false) {
                let mut file = out.create(&path)?;
                let mut stream = tarball::open_stream(archive, c)?;
                file.copy(&mut stream, &mut vec![0; BUFFER], u64::MAX, |_| {})?;
                file.finish(None)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn make_dir(parent: &Path, name: &str) -> Result<PathBuf> {
    for n in 1..100_000 {
        let path = parent.join(numbered(name, n));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(&path, e)),
        }
    }
    Err(Error::Unsupported(fill("too many folders named {name}", &[("name", &name)])))
}

/// The archive's own files, as Windows would compare them. Unpacking never replaces those.
fn own_files(archive: &Path) -> HashSet<String> {
    let parts = Format::all_parts(archive);
    parts.iter().filter_map(|p| fs::canonicalize(p).ok()).map(|p| p.to_string_lossy().to_lowercase()).collect()
}

/// What happens to files that are already there.
struct Rule<'a> {
    conflict: Conflict,
    /// With this, the result joins a folder that is already there. These are never replaced.
    keep: Option<HashSet<String>>,
    /// Files whose name the archive has more than once, with that name.
    numbered: HashMap<PathBuf, String>,
    /// How often to try again, for all files together: a folder full of files in use must not take hours.
    tries: Cell<u32>,
    control: &'a Control,
}

impl Rule<'_> {
    fn keeps(&self, target: &Path) -> bool {
        self.keep.as_ref().is_some_and(|k| k.contains(&target.to_string_lossy().to_lowercase()))
    }
}

/// Whether something else is found under this name: Windows gives long names a second, short one.
fn is_alias(target: &Path) -> bool {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    // A link leads elsewhere on purpose, and nothing goes through it anyway.
    !fs::symlink_metadata(target).is_ok_and(|m| platform::is_link(&m))
        && fs::canonicalize(target).map_or_else(|_| !is_listed(target), |real| name(&real) != name(target))
}

/// Whether its folder shows this name, which it never does for a short one. Some drives can't say what a file is
/// really called.
fn is_listed(target: &Path) -> bool {
    let name = |n: &std::ffi::OsStr| n.to_string_lossy().to_lowercase();
    let wanted = target.file_name().map(name);
    let items = target.parent().and_then(|p| fs::read_dir(p).ok()).into_iter().flatten().flatten();
    items.map(|i| name(&i.file_name())).any(|n| Some(n) == wanted)
}

fn files_in(path: &Path) -> u64 {
    if !path.is_dir() {
        return 1;
    }
    fs::read_dir(path).into_iter().flatten().flatten().map(|i| files_in(&i.path())).sum()
}

/// Moves the unpacked result to its final place and returns that place.
fn settle(work: &Path, into: &Path, stem: &str, own: bool, rule: &Rule, report: &mut Report) -> Result<PathBuf> {
    let found: Vec<_> = fs::read_dir(work).map_err(|e| Error::io(work, e))?.take(2).collect();
    if let [Ok(only)] = found.as_slice()
        && !own
        && only.file_type().is_ok_and(|t| t.is_dir())
        && let Some(name) = only.file_name().to_str()
    {
        let moved = place(&only.path(), into, name, rule, report);
        let _ = fs::remove_dir(work);
        return moved;
    }
    let name = sanitize(stem).map_or_else(|_| "archive".into(), |p| p.to_string());
    place(work, into, &name, rule, report)
}

fn place(from: &Path, into: &Path, name: &str, rule: &Rule, report: &mut Report) -> Result<PathBuf> {
    let target = into.join(name);
    let is_dir = fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir());
    if rule.keep.is_none() || !is_dir || is_alias(&target) {
        return move_dir(from, into, name);
    }
    join(from, &target, rule, report)?;
    Ok(target)
}

/// Moves everything into a folder that exists, after asking about the files that are there if that
/// is the rule.
fn join(from: &Path, to: &Path, rule: &Rule, report: &mut Report) -> Result<()> {
    // Full paths have no length limit on Windows.
    let full = |p: &Path| fs::canonicalize(p).map_err(|e| Error::io(p, e));
    let source = platform::hold(from).map_err(|e| Error::io(from, e))?;
    let _dest = platform::hold(to).map_err(|e| Error::io(to, e))?;
    let (work, to) = (full(from)?, full(to)?);
    let mut chosen = HashMap::new();
    if rule.conflict == Conflict::Ask {
        let (mut items, mut found) = (Vec::new(), Vec::new());
        clashes(&work, &to, "", rule, &mut items, &mut found);
        if !found.is_empty() {
            chosen = items.into_iter().zip(rule.control.ask(found)?).collect();
        }
    }
    merge(&work, &to, rule, &chosen, report)?;
    source.release();
    // A drop only goes on when nothing else is in the folder, so somebody else's look at it is waited for.
    for _ in 0..20 {
        if fs::remove_dir_all(from).is_ok() || !from.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Every file that could take the place of one that is there, in the order people expect.
fn clashes(from: &Path, to: &Path, at: &str, rule: &Rule, items: &mut Vec<PathBuf>, found: &mut Vec<Clash>) {
    let (Ok(_source), Ok(_dest)) = (platform::hold(from), platform::hold(to)) else { return };
    let mut inside: Vec<_> = fs::read_dir(from).into_iter().flatten().flatten().map(|i| i.path()).collect();
    inside.sort_by_cached_key(|p| (p.is_dir(), p.to_string_lossy().to_lowercase()));
    for item in inside {
        let target = to.join(item.file_name().unwrap_or_default());
        let name = format!("{at}{}", item.file_name().unwrap_or_default().to_string_lossy());
        let (Ok(new), Ok(old)) = (fs::symlink_metadata(&item), fs::symlink_metadata(&target)) else { continue };
        if new.is_dir() && old.is_dir() {
            clashes(&item, &target, &format!("{name}\\"), rule, items, found);
        } else if new.is_file() && old.is_file() && !rule.keeps(&target) && !is_alias(&target) {
            let info = |m: fs::Metadata| EntryInfo {
                name: name.clone(),
                size: m.len(),
                packed: None,
                modified: m.modified().ok(),
                is_dir: false,
                encrypted: false,
            };
            found.push(Clash { old: info(old), new: info(new), name: name.clone() });
            items.push(item);
        }
    }
}

/// Moves everything into a folder that exists. `chosen` has the answers, if there was a question.
fn merge(from: &Path, to: &Path, rule: &Rule, chosen: &HashMap<PathBuf, Conflict>, report: &mut Report) -> Result<()> {
    let _source = platform::hold(from).map_err(|e| Error::io(from, e))?;
    let _dest = platform::hold(to).map_err(|e| Error::io(to, e))?;
    for item in fs::read_dir(from).map_err(|e| Error::io(from, e))? {
        let item = item.map_err(|e| Error::io(from, e))?;
        let (item, mut target) = (item.path(), to.join(item.file_name()));
        let name = item.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut replace = false;
        if let Ok(there) = fs::symlink_metadata(&target) {
            let (folder, file, alias) = (item.is_dir(), there.is_file(), is_alias(&target));
            if folder && platform::is_link(&there) {
                report.problems.push(format!("{name}: {}", tr("blocked, the path goes through a link")));
                report.files = report.files.saturating_sub(files_in(&item));
                continue;
            }
            if folder && there.is_dir() && !alias {
                merge(&item, &target, rule, chosen, report)?;
                continue;
            }
            let conflict = match rule.conflict {
                _ if alias => Conflict::Rename,
                // One that came after the question stays, too.
                Conflict::Ask => chosen.get(&item).copied().unwrap_or(Conflict::Rename),
                all => all,
            };
            if conflict == Conflict::Skip {
                report.skipped = true;
                report.notes.push(fill("{name} already exists, skipped", &[("name", &name)]));
                report.files = report.files.saturating_sub(files_in(&item));
                continue;
            }
            // A name with a number from Shoko has nothing to do with the file that is there.
            let real = rule.numbered.get(&item);
            let other = real.is_some() && rule.conflict != Conflict::Ask;
            // A link, the archive itself, or a folder in the place of a file: nothing to replace.
            if folder || !file || conflict == Conflict::Rename || rule.keeps(&target) || other {
                let base = real.unwrap_or(&name);
                // Nor a name that another file from the archive still needs.
                let free = |p: &String| [to, from].iter().all(|d| fs::symlink_metadata(d.join(p)).is_err());
                let free = (2..100_000).map(|n| numbered(base, n)).find(free).map(|p| to.join(p));
                target =
                    free.ok_or_else(|| Error::Unsupported(fill("too many files named {name}", &[("name", &name)])))?;
                let saved = target.file_name().unwrap_or_default().to_string_lossy();
                report
                    .notes
                    .push(fill("{name} already exists, saved as {saved}", &[("name", &name), ("saved", &saved)]));
            } else {
                replace = true;
            }
        }
        let most = rule.tries.get().min(PATIENCE);
        let mut left = most;
        let moved = platform::rename(&item, &target, replace, &mut left);
        rule.tries.set(rule.tries.get() - (most - left));
        if let Err(e) = moved {
            report.problems.push(format!("{name}: {e}"));
            report.files = report.files.saturating_sub(files_in(&item));
        }
    }
    Ok(())
}

fn move_dir(from: &Path, into: &Path, name: &str) -> Result<PathBuf> {
    let (mut n, mut attempts) = (1, 0);
    loop {
        // Folder names keep their dots: "v1.2" becomes "v1.2 (2)".
        let target = into.join(if n == 1 { name.to_owned() } else { format!("{name} ({n})") });
        if fs::symlink_metadata(&target).is_ok() {
            n += 1;
            continue;
        }
        match fs::rename(from, &target) {
            Ok(()) => return Ok(target),
            // Antivirus or Explorer may still be looking at the new files for a moment.
            Err(_) if attempts < 60 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(Error::io(&target, e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_shows_only_real_names() {
        let dir = std::env::temp_dir().join(format!("shoko-listed-{}", std::process::id()));
        fs::create_dir_all(dir.join("Some folder")).unwrap();
        fs::write(dir.join("A long file name.txt"), "").unwrap();
        for (name, there) in [
            ("A long file name.txt", true),
            ("a LONG file name.TXT", true),
            ("some folder", true),
            ("ALONGF~1.TXT", false),
            ("SOMEFO~1", false),
            ("none/a.txt", false),
        ] {
            assert_eq!(is_listed(&dir.join(name)), there, "{name}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
