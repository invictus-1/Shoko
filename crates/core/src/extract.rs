use crate::names::NameEncoding;
use crate::output::{BUFFER, Conflict, Output, Report, Selection, numbered};
use crate::sanitize::sanitize;
use crate::secret::Password;
use crate::{Control, Error, Format, Limits, Result, platform, sevenz::SevenZ, tarball, zip::Zip};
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

#[derive(Debug)]
pub struct Listing {
    pub format: Format,
    /// True when listing did not require unpacking the whole archive.
    pub instant: bool,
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

fn size_of(path: &Path) -> Result<u64> {
    Ok(fs::metadata(path).map_err(|e| Error::io(path, e))?.len())
}

pub fn list(archive: &Path, options: &ExtractOptions, control: &Control) -> Result<Listing> {
    let format = Format::detect(archive)?;
    let limits = &options.limits;
    let (instant, entries) = match format {
        Format::Zip => {
            let zip = Zip::open(archive, options.encoding, limits)?;
            (true, zip.entries.into_iter().map(|e| e.info).collect())
        }
        Format::SevenZ => (true, SevenZ::open(archive, options.password.as_ref(), limits)?.list()),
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
    Ok(Listing { format, instant, entries })
}

/// Reads and verifies everything without writing anything.
pub fn test(archive: &Path, options: &ExtractOptions, control: &Control) -> Result<Report> {
    unpack(archive, Format::detect(archive)?, None, options, control)
}

pub fn extract(archive: &Path, into: &Path, options: &ExtractOptions, control: &Control) -> Result<Report> {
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
    let limits = &options.limits;
    let mark = into.and_then(|_| platform::read_web_mark(archive));
    let out = Output::new(into, mark, options, control, size_of(archive)?)?;
    match format {
        Format::Zip => Zip::open(archive, options.encoding, limits)?.extract(options.password.as_ref(), &out)?,
        Format::SevenZ => SevenZ::open(archive, options.password.as_ref(), limits)?.extract(&out)?,
        Format::Tar(c) => match tarball::open_index(archive, c, limits) {
            Some((file, index)) => tarball::extract_indexed(&file, &index, &out)?,
            None => tarball::extract_stream(archive, c, options.encoding, limits, &out)?,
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
    Ok(out.into_report())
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
