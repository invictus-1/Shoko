use crate::names::NameEncoding;
use crate::output::{BUFFER, Conflict, Output, Report, Selection, numbered};
use crate::sanitize::sanitize;
use crate::secret::Password;
use crate::{Control, Error, Format, Limits, Result, cab::Cab, iso::Iso, lzh::Lzh, rar::Rar, sevenz::SevenZ, zip::Zip};
use crate::{platform, tarball};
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
        Format::Iso => (true, Iso::open(archive, options.encoding, limits)?.list()),
        Format::Cab => (true, Cab::open(archive, options.encoding, limits)?.list()),
        Format::Lzh => (true, Lzh::open(archive, options.encoding, limits)?.list()),
        Format::Tar(c) => match tarball::open_index(archive, c, limits) {
            Some((_, index)) => (true, index.items.iter().map(EntryInfo::from).collect()),
            None => {
                let stream = tarball::open_stream(archive, c)?;
                (false, tarball::list_stream(stream, options.encoding, limits, control, size_of(archive)?)?)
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
            Format::Zip | Format::SevenZ => true,
            // Only the kind Shoko makes: it has an index.
            Format::Tar(_) => instant,
            _ => false,
        };
    Ok(Listing { format, instant, editable, entries })
}

/// Reads and verifies everything without writing anything.
pub fn test(archive: &Path, options: &ExtractOptions, control: &Control) -> Result<Report> {
    let archive = &Format::first_part(archive);
    unpack(archive, Format::detect(archive)?, None, options, control)
}

pub fn extract(archive: &Path, into: &Path, options: &ExtractOptions, control: &Control) -> Result<Report> {
    let archive = &Format::first_part(archive);
    let format = Format::detect(archive)?;
    fs::create_dir_all(into).map_err(|e| Error::io(into, e))?;
    if options.destination == Destination::Direct || matches!(format, Format::Single(_)) {
        let mut report = unpack(archive, format, Some(into), options, control)?;
        report.output = into.to_owned();
        return Ok(report);
    }
    // Unpack into a private folder first, then look at what came out. This works for every
    // format without reading the archive twice, and a cancelled job leaves nothing behind.
    let work = make_dir(into, &format!(".unpacking-{}", std::process::id()))?;
    match unpack(archive, format, Some(&work), options, control) {
        Ok(mut report) => {
            report.output = settle(&work, into, &Format::stem(archive))?;
            Ok(report)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&work);
            Err(e)
        }
    }
}

fn unpack(
    archive: &Path,
    format: Format,
    into: Option<&Path>,
    options: &ExtractOptions,
    control: &Control,
) -> Result<Report> {
    let mark = into.and_then(|_| platform::read_web_mark(archive));
    let out = Output::new(into, mark, options, control, size_of(archive)?)?;
    read_into(&out, archive, format, options)?;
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
        Format::Iso => Iso::open(archive, options.encoding, limits)?.extract(out)?,
        Format::Cab => Cab::open(archive, options.encoding, limits)?.extract(out)?,
        Format::Lzh => Lzh::open(archive, options.encoding, limits)?.extract(out)?,
        Format::Tar(c) => match tarball::open_index(archive, c, limits) {
            Some((file, index)) => tarball::extract_indexed(&file, &index, out)?,
            None => tarball::extract_stream(archive, c, options.encoding, limits, out)?,
        },
        Format::Single(c) => {
            let name = Format::stem(archive);
            if let Some(path) = out.accept(&name, false)
                && let Some(mut file) = out.create(&path)?
            {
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
    Err(Error::Unsupported(format!("too many folders named {name}")))
}

/// Moves the unpacked result to its final place and returns that place.
fn settle(work: &Path, into: &Path, stem: &str) -> Result<PathBuf> {
    let found: Vec<_> = fs::read_dir(work).map_err(|e| Error::io(work, e))?.take(2).collect();
    if let [Ok(only)] = found.as_slice()
        && only.file_type().is_ok_and(|t| t.is_dir())
        && let Some(name) = only.file_name().to_str()
    {
        let moved = move_dir(&only.path(), into, name)?;
        let _ = fs::remove_dir(work);
        return Ok(moved);
    }
    let name = sanitize(stem).map_or_else(|_| "archive".into(), |p| p.to_string());
    move_dir(work, into, &name)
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
