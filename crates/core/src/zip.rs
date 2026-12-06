//! ZIP reading. Entries are unpacked in parallel and verified against the central directory.

use crate::extract::EntryInfo;
use crate::names::{self, NameEncoding};
use crate::output::{BUFFER, Output};
use crate::{Error, Limits, Result, pipeline};
use rawzip::{CompressionMethod, FileReader, ZipArchive, ZipArchiveEntryWayfinder, time::ZipDateTimeKind};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, SystemTime};

const UNICODE_PATH: u16 = 0x7075;
/// Entries at least this big are started first, so one does not hold up the finish line.
const BIG: u64 = 16 << 20;

pub(crate) struct Entry {
    pub info: EntryInfo,
    way: ZipArchiveEntryWayfinder,
    method: CompressionMethod,
    crc: u32,
    offset: u64,
    symlink: bool,
}

pub(crate) struct Zip {
    path: PathBuf,
    archive: ZipArchive<FileReader>,
    pub entries: Vec<Entry>,
}

impl Zip {
    pub fn open(path: &Path, encoding: NameEncoding, limits: &Limits) -> Result<Zip> {
        let file = File::open(path).map_err(|e| Error::io(path, e))?;
        let mut buf = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
        let archive = open_archive(file)?;
        limits.check_entries(archive.entries_hint())?;

        let mut entries = Vec::new();
        // Names without a UTF-8 label, decoded together once all of them are known.
        let mut unlabelled: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut walk = archive.entries(&mut buf);
        while let Some(e) = walk.next_entry().map_err(Error::corrupt)? {
            limits.check_entries(entries.len() as u64 + 1)?;
            let path = e.file_path();
            let raw = path.as_bytes();
            let name = if let Some(name) = unicode_path(&e, raw) {
                name
            } else if e.flags().is_utf8() && std::str::from_utf8(raw).is_ok() {
                names::decode(raw, NameEncoding::Utf8)
            } else {
                unlabelled.push((entries.len(), raw.to_vec()));
                String::new()
            };
            entries.push(Entry {
                info: EntryInfo {
                    name,
                    size: e.uncompressed_size_hint(),
                    packed: Some(e.compressed_size_hint()),
                    modified: modified(e.last_modified()),
                    is_dir: false,
                    encrypted: e.flags().is_encrypted(),
                },
                way: e.wayfinder(),
                method: e.compression_method(),
                crc: e.crc32(),
                offset: e.local_header_offset(),
                symlink: e.mode().is_symlink(),
            });
        }
        if entries.len() as u64 != archive.entries_hint() {
            return Err(Error::Corrupt("the file list is incomplete".into()));
        }
        let encoding = match encoding {
            NameEncoding::Auto => names::detect(unlabelled.iter().map(|(_, n)| n.as_slice())),
            e => e,
        };
        for (i, raw) in unlabelled {
            entries[i].info.name = names::decode(&raw, encoding);
        }
        // Judged on the decoded name: a Shift-JIS name can end in a raw 0x5C byte.
        for e in &mut entries {
            e.info.is_dir = e.info.size == 0 && e.info.name.ends_with(['/', '\\']);
        }
        Ok(Zip { path: path.to_owned(), archive, entries })
    }

    pub fn extract(&self, out: &Output) -> Result<()> {
        self.reject_overlaps()?;
        let total = self.entries.iter().map(|e| e.info.size).fold(0, u64::saturating_add);
        out.control.bytes_total.store(total, Relaxed);
        let mut order: Vec<&Entry> = self.entries.iter().collect();
        order.sort_by_key(|e| std::cmp::Reverse(e.info.size.max(BIG)));
        pipeline::run(
            1024,
            false,
            |send| order.into_iter().try_for_each(send),
            // Windows lets only one thread at a time read through a handle, so each gets its own.
            || (File::open(&self.path).ok().and_then(|f| open_archive(f).ok()), vec![0; BUFFER]),
            |(own, buf), e: &Entry| {
                let archive = own.as_ref().unwrap_or(&self.archive);
                out.settle(&e.info.name, extract_one(archive, e, out, buf))
            },
            pipeline::drain,
        )
    }

    /// Entries sharing the same compressed bytes are how the worst zip bombs work. Uses only the
    /// file list: each entry needs room for its header and data before the next one starts.
    fn reject_overlaps(&self) -> Result<()> {
        const HEADER: u64 = 30;
        let range = |e: &Entry| (e.offset, e.offset.saturating_add(HEADER).saturating_add(e.info.packed.unwrap_or(0)));
        let mut ranges: Vec<_> = self.entries.iter().map(range).collect();
        ranges.sort_unstable();
        if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
            return Err(Error::Limit("entries overlap each other (zip bomb)".into()));
        }
        Ok(())
    }
}

fn open_archive(file: File) -> Result<ZipArchive<FileReader>> {
    ZipArchive::from_file(file, &mut vec![0; rawzip::RECOMMENDED_BUFFER_SIZE]).map_err(Error::corrupt)
}

fn extract_one(archive: &ZipArchive<FileReader>, e: &Entry, out: &Output, buf: &mut [u8]) -> Result<()> {
    let Some(path) = out.accept(&e.info.name, e.info.is_dir) else { return Ok(()) };
    if e.info.is_dir {
        return out.make_dir(&path);
    }
    if e.symlink {
        return Err(Error::Unsupported("links inside archives are not created".into()));
    }
    if e.info.encrypted {
        return Err(Error::Unsupported("password-protected entry".into()));
    }
    let data = archive.get_entry(e.way).map_err(Error::corrupt)?;
    let capacity = e.info.packed.unwrap_or(0).clamp(64, BUFFER as u64) as usize;
    let raw = BufReader::with_capacity(capacity, data.reader());
    let mut reader: Box<dyn Read> = match e.method {
        CompressionMethod::STORE => Box::new(raw),
        CompressionMethod::DEFLATE => Box::new(flate2::bufread::DeflateDecoder::new(raw)),
        CompressionMethod::ZSTD => Box::new(zstd::stream::read::Decoder::with_buffer(raw).map_err(Error::corrupt)?),
        other => return Err(Error::Unsupported(format!("ZIP compression method {}", other.as_u16()))),
    };
    let Some(mut file) = out.create(&path)? else { return Ok(()) };
    let mut crc = crc32fast::Hasher::new();
    file.copy(&mut reader, buf, e.info.size, |d| crc.update(d))?;
    if file.written != e.info.size || crc.finalize() != e.crc {
        return Err(Error::Corrupt("checksum does not match".into()));
    }
    file.finish(e.info.modified)
}

/// Info-ZIP's UTF-8 name field, valid only while its checksum matches the plain name.
fn unicode_path(e: &rawzip::ZipFileHeaderRecord, raw: &[u8]) -> Option<String> {
    let (_, data) = e.extra_fields().find(|(id, _)| id.as_u16() == UNICODE_PATH)?;
    let (head, name) = data.split_at_checked(5)?;
    let crc = u32::from_le_bytes(head[1..5].try_into().ok()?);
    if head[0] != 1 || crc != crc32fast::hash(raw) {
        return None;
    }
    String::from_utf8(name.to_vec()).ok()
}

fn modified(t: ZipDateTimeKind) -> Option<SystemTime> {
    let secs = match t {
        ZipDateTimeKind::Utc(t) => t.to_unix(),
        // Classic ZIP times are in the local time of whoever made the archive.
        ZipDateTimeKind::Local(t) => {
            let (date, time) = ((t.month() as i8, t.day() as i8), (t.hour() as i8, t.minute() as i8, t.second() as i8));
            let local = jiff::civil::DateTime::new(t.year() as i16, date.0, date.1, time.0, time.1, time.2, 0).ok()?;
            jiff::tz::TimeZone::system().to_timestamp(local).ok()?.as_second()
        }
    };
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(secs).ok()?))
}
