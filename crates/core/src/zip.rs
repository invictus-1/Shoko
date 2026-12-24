// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! ZIP reading. Entries are unpacked in parallel and verified against the central directory.

use crate::extract::EntryInfo;
use crate::names::{self, NameEncoding};
use crate::output::{BUFFER, Output};
use crate::parts::Parts;
use crate::secret::{AesInfo, AesReader, Password};
use crate::{Error, Limits, Result, pipeline};
use rawzip::{
    CompressionMethod, ZipArchive, ZipArchiveEntryWayfinder, extra_fields::ExtraFieldId, time::ZipDateTimeKind,
    zipcrypto::Decryptor,
};
use shoko_words::{self as words, tr};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, SystemTime};

const UNICODE_PATH: u16 = 0x7075;
/// Entries at least this big are started first, so one does not hold up the finish line.
const BIG: u64 = 16 << 20;

pub(crate) struct Entry {
    pub info: EntryInfo,
    /// Where its line in the file list is.
    pub record: u64,
    /// Its sizes are written again behind the data.
    pub streamed: bool,
    way: ZipArchiveEntryWayfinder,
    method: CompressionMethod,
    crc: u32,
    pub offset: u64,
    symlink: bool,
    aes: Option<AesInfo>,
    /// Old-style encryption: the last byte of its header must decrypt to one of these.
    check: [u8; 2],
}

pub(crate) struct Zip {
    path: PathBuf,
    /// For copying raw data.
    pub file: Parts,
    /// Where the file list starts.
    pub directory: u64,
    archive: ZipArchive<Parts>,
    pub entries: Vec<Entry>,
}

impl Zip {
    pub fn open(path: &Path, encoding: NameEncoding, limits: &Limits) -> Result<Zip> {
        let file = Parts::open(path)?;
        let mut buf = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
        let archive = open_archive(Parts::open(path)?)?;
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
            let mut method = e.compression_method();
            let mut aes = None;
            if method == CompressionMethod::AES {
                let field = e.extra_fields().find(|(id, _)| *id == ExtraFieldId::AES);
                aes = field.and_then(|(_, data)| AesInfo::parse(data));
                method = aes.map_or(method, |a| CompressionMethod::from(a.method));
            }
            entries.push(Entry {
                info: EntryInfo {
                    name,
                    size: e.uncompressed_size_hint(),
                    packed: Some(e.compressed_size_hint()),
                    modified: modified(e.last_modified()),
                    is_dir: false,
                    encrypted: e.flags().is_encrypted(),
                },
                record: e.central_directory_offset(),
                streamed: e.flags().has_data_descriptor(),
                way: e.wayfinder(),
                method,
                crc: e.crc32(),
                offset: e.local_header_offset(),
                symlink: e.mode().is_symlink(),
                aes,
                check: [(e.crc32() >> 24) as u8, (e.last_modified_dos().packed_time() >> 8) as u8],
            });
        }
        if entries.len() as u64 != archive.entries_hint() {
            return Err(Error::Corrupt(tr("the file list is incomplete").into()));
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
        Ok(Zip { path: path.to_owned(), file, directory: archive.directory_offset(), archive, entries })
    }

    pub fn extract(&self, password: Option<&Password>, out: &Output) -> Result<()> {
        self.reject_overlaps()?;
        self.try_password(password, |name| out.wants(name))?;
        let mut order: Vec<&Entry> = self.entries.iter().filter(|e| out.concerns(&e.info.name)).collect();
        out.expect(order.iter().map(|e| (e.info.name.as_str(), e.info.size)));
        order.sort_by_key(|e| std::cmp::Reverse(e.info.size.max(BIG)));
        let nonsense = AtomicBool::new(false);
        pipeline::run(
            // Each thread opens the archive for itself, so there are no more of them than entries.
            order.len().clamp(1, 1024),
            false,
            |send| order.into_iter().try_for_each(send),
            // Windows lets only one thread at a time read through a handle, so each gets its own.
            || (Parts::open(&self.path).ok().and_then(|f| open_archive(f).ok()), vec![0; BUFFER]),
            |(own, buf), e: &Entry| {
                let archive = own.as_ref().unwrap_or(&self.archive);
                let result = extract_one(archive, e, password, out, buf);
                let old = e.info.encrypted && e.aes.is_none();
                if old && matches!(result, Err(Error::Password { .. } | Error::Corrupt(_))) {
                    nonsense.store(true, Relaxed);
                }
                out.settle(&e.info.name, result)
            },
            pipeline::drain,
        )?;
        // The old encryption lets one wrong password in 256 through. Then nothing comes out right.
        match nonsense.into_inner() && out.empty() && !password.is_some_and(|p| self.surely_fits(p)) {
            true => Err(Error::Password { wrong: true }),
            false => Ok(()),
        }
    }

    /// Asks for a password before anything is written. Looks at several entries: the old encryption
    /// accepts one wrong password in 256, and some archives use more than one password.
    pub fn try_password(&self, password: Option<&Password>, wants: impl Fn(&str) -> bool) -> Result<()> {
        let locked = self.entries.iter().filter(|e| e.info.encrypted && !e.info.is_dir && wants(&e.info.name));
        let (mut tried, mut wrong) = (0, 0);
        for e in locked.take(8) {
            let password = password.ok_or(Error::Password { wrong: false })?;
            let Ok(data) = self.archive.get_entry(e.way) else { continue };
            tried += 1;
            wrong += u32::from(matches!(unlock(data.reader(), e, password), Err(Error::Password { .. })));
        }
        if wrong * 2 > tried { Err(Error::Password { wrong: true }) } else { Ok(()) }
    }

    /// Whether the password looks right for so many files that it can't be luck.
    fn surely_fits(&self, password: &Password) -> bool {
        let locked = self.entries.iter().filter(|e| e.info.encrypted && !e.info.is_dir).take(100);
        let tries =
            locked.filter_map(|e| Some(unlock(self.archive.get_entry(e.way).ok()?.reader(), e, password).is_ok()));
        let (mut right, mut wrong) = (0, 0);
        tries.for_each(|fits| *if fits { &mut right } else { &mut wrong } += 1);
        right >= 3 && right > wrong
    }

    pub fn data_end(&self, e: &Entry) -> Result<u64> {
        Ok(self.archive.get_entry(e.way).map_err(Error::corrupt)?.compressed_data_range().1)
    }

    pub fn comment(&self) -> Result<Vec<u8>> {
        let mut comment = Vec::new();
        self.archive.comment().take(u16::MAX.into()).read_to_end(&mut comment).map_err(Error::corrupt)?;
        Ok(comment)
    }

    /// Entries sharing the same compressed bytes are how the worst zip bombs work. Uses only the
    /// file list: each entry needs room for its header and data before the next one starts.
    pub fn reject_overlaps(&self) -> Result<()> {
        const HEADER: u64 = 30;
        let range = |e: &Entry| (e.offset, e.offset.saturating_add(HEADER).saturating_add(e.info.packed.unwrap_or(0)));
        let mut ranges: Vec<_> = self.entries.iter().map(range).collect();
        ranges.sort_unstable();
        if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
            return Err(Error::Limit(tr("entries overlap each other (zip bomb)").into()));
        }
        Ok(())
    }
}

fn open_archive(file: Parts) -> Result<ZipArchive<Parts>> {
    let (len, mut buf) = (file.len(), vec![0; rawzip::RECOMMENDED_BUFFER_SIZE]);
    rawzip::ZipLocator::new().locate_in_reader(file, &mut buf, len).map_err(|(_, e)| Error::corrupt(e))
}

enum Unlocked<R> {
    Aes(AesReader<R>),
    Old(Decryptor<R>),
}

fn unlock<R: Read + Clone>(data: R, e: &Entry, password: &Password) -> Result<Unlocked<R>> {
    if let Some(info) = e.aes {
        return AesReader::new(data, e.info.packed.unwrap_or(0), info, password).map(Unlocked::Aes);
    }
    for spelling in password.spellings() {
        let reader = Decryptor::new(data.clone(), &spelling).map_err(Error::corrupt)?;
        if e.check.contains(&reader.check_byte()) {
            return Ok(Unlocked::Old(reader));
        }
    }
    Err(Error::Password { wrong: true })
}

fn extract_one(
    archive: &ZipArchive<Parts>,
    e: &Entry,
    password: Option<&Password>,
    out: &Output,
    buf: &mut [u8],
) -> Result<()> {
    let Some(path) = out.accept(&e.info.name, e.info.is_dir) else { return Ok(()) };
    if e.info.is_dir {
        return out.make_dir(&path);
    }
    if e.symlink {
        return Err(Error::Unsupported(tr("links inside archives are not created").into()));
    }
    let data = archive.get_entry(e.way).map_err(Error::corrupt)?;
    let mut plain = data.reader();
    let mut unlocked = None;
    let source: &mut dyn Read = if e.info.encrypted {
        match unlocked.insert(unlock(data.reader(), e, password.ok_or(Error::Password { wrong: false })?)?) {
            Unlocked::Aes(r) => r,
            Unlocked::Old(r) => r,
        }
    } else {
        &mut plain
    };
    let capacity = e.info.packed.unwrap_or(0).clamp(64, BUFFER as u64) as usize;
    let raw = BufReader::with_capacity(capacity, source);
    let mut reader: Box<dyn Read> = match e.method {
        CompressionMethod::STORE => Box::new(raw),
        CompressionMethod::DEFLATE => Box::new(flate2::bufread::DeflateDecoder::new(raw)),
        CompressionMethod::ZSTD => Box::new(zstd::stream::read::Decoder::with_buffer(raw).map_err(Error::corrupt)?),
        other => {
            return Err(Error::Unsupported(words::fill(
                "ZIP compression method {method}",
                &[("method", &other.as_u16())],
            )));
        }
    };
    let mut file = out.create(&path)?;
    let mut crc = crc32fast::Hasher::new();
    file.copy(&mut reader, buf, e.info.size, |d| crc.update(d))?;
    drop(reader);
    let has_crc = e.aes.is_none_or(|a| a.has_crc);
    if file.written != e.info.size || (has_crc && crc.finalize() != e.crc) {
        return Err(match e.info.encrypted && e.aes.is_none() {
            true => Error::Password { wrong: true },
            false => Error::Corrupt(tr("checksum does not match").into()),
        });
    }
    if let Some(Unlocked::Aes(r)) = unlocked {
        r.verify()?;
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
