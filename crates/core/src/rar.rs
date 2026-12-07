// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! RAR reading, single files and sets of volumes. The library unpacks; everything it produces goes
//! through `Output` like any other format, and the library itself never gets to write a file.

use crate::extract::EntryInfo;
use crate::names::{self, NameEncoding};
use crate::output::Output;
use crate::secret::Password;
use crate::stream::{self, Taker};
use crate::{Error, Limits, Result, pipeline};
use rars::read_session::ReadSession;
use rars::{Archive, ArchiveMember, ArchiveReadOptions, ErrorKind, ExtractedLink, ExtractionDecision};
use rars::{ExtractionErrorAction, Timestamp};
use std::io::{self, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::SystemTime;

const MB: u64 = 1 << 20;
/// WinRAR opens this much without asking.
const MAX_DICTIONARY: u64 = 4096 * MB;
/// A file this small may be unpacked in memory, to try a password or to fetch it from a set.
const IN_MEMORY: u64 = 64 * MB;

struct Entry {
    info: EntryInfo,
    size_known: bool,
    /// Links and references to other files have no data of their own.
    has_data: bool,
}

pub(crate) struct Rar {
    volumes: Vec<Archive>,
    entries: Vec<Entry>,
    password: Option<Password>,
    encoding: NameEncoding,
    solid: bool,
}

/// What the library's thread tells ours.
enum News {
    Start {
        name: String,
        modified: Option<SystemTime>,
        is_dir: bool,
    },
    Data(Vec<u8>),
    /// Complete, and its checksum was right.
    Done,
    /// Unpacked only to reach what comes after it.
    Skipped(usize),
    Failed {
        name: String,
        error: Error,
    },
    /// The same contents as another file.
    Copy(Copy),
}

struct Copy {
    name: String,
    of: String,
    modified: Option<SystemTime>,
}

/// Gets one file's data from the library. Only a flush says that the checksum was right.
struct Sink {
    send: SyncSender<News>,
    /// Set once nobody listens any more.
    gone: Arc<AtomicBool>,
    wanted: bool,
}

impl Sink {
    fn tell(&self, news: News) -> io::Result<()> {
        self.send.send(news).map_err(|_| {
            self.gone.store(true, Relaxed);
            io::ErrorKind::BrokenPipe.into()
        })
    }
}

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // Pieces of a fixed size, so the waiting line cannot hold much memory.
        let data = &data[..data.len().min(256 << 10)];
        if !data.is_empty() {
            self.tell(if self.wanted { News::Data(data.to_vec()) } else { News::Skipped(data.len()) })?;
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.wanted { self.tell(News::Done) } else { Ok(()) }
    }
}

fn time(t: Option<Timestamp>) -> Option<SystemTime> {
    t.and_then(|t| t.try_into().ok())
}

fn error(e: &rars::Error) -> Error {
    let e = e.root_cause();
    match e.kind() {
        ErrorKind::PasswordRequired => Error::Password { wrong: false },
        ErrorKind::BadPassword => Error::Password { wrong: true },
        ErrorKind::Cancelled => Error::Cancelled,
        ErrorKind::ResourceLimit => Error::Limit(e.to_string()),
        _ if matches!(e, rars::Error::Rar3VmProgramRefused) => {
            Error::Unsupported("a file packed with its own little program".into())
        }
        ErrorKind::UnsupportedFeature | ErrorKind::UnsupportedFormat => Error::Unsupported(e.to_string()),
        ErrorKind::ChecksumMismatch => Error::Corrupt("checksum does not match".into()),
        _ => Error::corrupt(e),
    }
}

/// The library is careful, but a crash inside it must still not take Shoko down.
fn guarded<T>(work: impl FnOnce() -> rars::Result<T>) -> Result<T> {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(result) => result.map_err(|e| error(&e)),
        Err(_) => Err(Error::Corrupt("the decoder failed on malformed data".into())),
    }
}

fn reading<'a>(password: Option<&'a Password>, limits: &Limits) -> ArchiveReadOptions<'a> {
    ArchiveReadOptions::with_optional_password(password.map(|p| p.text().as_bytes()))
        .with_max_header_count(limits.max_entries.saturating_add(1000))
        .with_max_header_bytes(512 * MB)
        .with_rar50_dictionary_size_limit(MAX_DICTIONARY)
        .with_threads(pipeline::threads())
}

fn continues(volume: &Archive) -> bool {
    let flagged = match volume {
        Archive::Rar15To40(a) => {
            a.blocks.iter().any(|b| matches!(b, rars::rar15_40::Block::End(e) if e.has_next_volume()))
        }
        Archive::Rar50Plus(a) => {
            a.blocks.iter().any(|b| matches!(b, rars::rar50::Block::End(e) if e.has_next_volume()))
        }
        _ => false,
    };
    flagged || volume.member_refs().last().is_some_and(|m| m.to_owned().meta.is_split_after)
}

impl Rar {
    pub fn open(path: &Path, password: Option<&Password>, encoding: NameEncoding, limits: &Limits) -> Result<Rar> {
        let mut session = ReadSession::new(reading(password, limits));
        let mut volumes = vec![guarded(|| session.read_path(path))?];
        // The end of each volume says whether there is another one.
        while volumes[0].is_volume() && volumes.last().is_some_and(continues) {
            let next = volumes[0].volume_path(path, volumes.len());
            let next = next.ok_or_else(|| Error::corrupt("the parts have names Shoko doesn't know"))?;
            if !next.is_file() {
                return Err(Error::missing(&next));
            }
            volumes.push(guarded(|| session.read_path(&next))?);
        }
        let solid = volumes.iter().any(Archive::is_solid);
        let members: Vec<ArchiveMember> = guarded(|| rars::volume_members(&volumes))?;
        limits.check_entries(members.len() as u64)?;
        let encoding = match encoding {
            NameEncoding::Auto => {
                names::detect(members.iter().filter(|m| !m.name_is_unicode()).map(|m| m.meta.name_bytes()))
            }
            e => e,
        };
        let entry = |m: &ArchiveMember| {
            let known = match &m.detail {
                rars::ArchiveMemberDetail::Rar50Plus { .. } => m.meta.unpacked_size < u64::MAX >> 1,
                _ => true,
            };
            Entry {
                info: EntryInfo {
                    name: name(m.meta.name_bytes(), m.name_is_unicode(), encoding),
                    size: if known && !m.meta.is_directory { m.meta.unpacked_size } else { 0 },
                    packed: (!solid && !m.meta.is_directory).then_some(m.meta.packed_size),
                    modified: time(m.meta.modification_time()),
                    is_dir: m.meta.is_directory,
                    encrypted: m.meta.is_encrypted,
                },
                size_known: known,
                has_data: !m.meta.is_directory && !m.meta.is_redirection,
            }
        };
        let entries = members.iter().map(entry).collect();
        Ok(Rar { volumes, entries, password: password.cloned(), encoding, solid })
    }

    pub fn list(self) -> Vec<EntryInfo> {
        self.entries.into_iter().map(|e| e.info).collect()
    }

    /// Asks for a password before anything is written, and tries it on one file.
    fn try_password(&self, out: &Output, options: ArchiveReadOptions) -> Result<()> {
        let locked = |e: &&(usize, &Entry)| e.1.info.encrypted && e.1.has_data && out.wants(&e.1.info.name);
        let mut all = self.entries.iter().enumerate().filter(|e| locked(&e));
        // In a solid archive a later file needs everything before it.
        let best = if self.solid { all.next() } else { all.min_by_key(|e| e.1.info.size) };
        let Some((index, entry)) = best else { return Ok(()) };
        if self.password.is_none() {
            return Err(Error::Password { wrong: false });
        }
        if entry.info.size > IN_MEMORY || !entry.size_known || (self.solid && index > 0) {
            return Ok(());
        }
        let options = options.with_max_total_output_bytes(IN_MEMORY);
        match guarded(|| rars::read_volume_member_at_with_options(&self.volumes, index, options)) {
            Err(Error::Corrupt(_)) => Err(Error::Password { wrong: true }),
            Err(e @ Error::Password { .. }) => Err(e),
            _ => Ok(()),
        }
    }

    pub fn extract(&self, out: &Output, limits: &Limits) -> Result<()> {
        let options = reading(self.password.as_ref(), limits);
        self.try_password(out, options)?;
        out.expect(self.entries.iter().map(|e| (e.info.name.as_str(), e.info.size)));
        out.remember();
        let mut copies = Vec::new();
        stream::unpack(out, |taker| {
            let (send, news) = sync_channel(64);
            let mut inbox = Inbox { news, waiting: None, error: None };
            std::thread::scope(|scope| {
                let library = scope.spawn(|| self.run(out, options, send));
                let taken = inbox.take_all(taker, &mut copies);
                // Hanging up makes the library stop if we did.
                drop(inbox);
                let ran = library.join().unwrap_or_else(|_| Err(Error::corrupt("the decoder failed")));
                taken.and(ran)
            })
        })?;
        for copy in copies {
            out.settle(&copy.name, out.duplicate(&copy.name, &copy.of, copy.modified))?;
        }
        Ok(())
    }

    /// Lets the library unpack what is wanted. Everything else is skipped if its data is not needed.
    fn run(&self, out: &Output, options: ArchiveReadOptions, send: SyncSender<News>) -> Result<()> {
        let mut left = self.entries.iter().filter(|e| out.wants(&e.info.name)).count();
        let partial = left < self.entries.len();
        let stopped = AtomicBool::new(false);
        let gone = Arc::new(AtomicBool::new(false));
        let hang_up = |_| {
            gone.store(true, Relaxed);
            rars::Error::from(io::Error::from(io::ErrorKind::BrokenPipe))
        };
        // The writer for the next file, with whether it is wanted.
        let mut start = |name: String, is_dir: bool, modified| -> rars::Result<(Sink, bool)> {
            let wanted = out.wants(&name);
            if wanted {
                left = left.saturating_sub(1);
                send.send(News::Start { name, modified, is_dir }).map_err(hang_up)?;
            } else if left == 0 {
                stopped.store(true, Relaxed);
            }
            Ok((Sink { send: send.clone(), gone: gone.clone(), wanted: wanted && !is_dir }, wanted))
        };
        let failed = |m: &ArchiveMember, e: &rars::Error| -> rars::Result<ExtractionErrorAction> {
            let error = error(e);
            if gone.load(Relaxed) || stopped.load(Relaxed) || matches!(error, Error::Password { .. }) {
                return Ok(ExtractionErrorAction::Abort);
            }
            let name = name(m.meta.name_bytes(), m.name_is_unicode(), self.encoding);
            if out.wants(&name) {
                send.send(News::Failed { name, error }).map_err(hang_up)?;
            }
            Ok(ExtractionErrorAction::Continue)
        };

        let in_memory = |e: &Entry| e.size_known && e.info.size <= IN_MEMORY;
        let wanted = || self.entries.iter().enumerate().filter(|(_, e)| e.has_data && out.wants(&e.info.name));
        let result = if partial && self.volumes.len() == 1 {
            let decide = |m: &ArchiveMember| {
                let name = name(m.meta.name_bytes(), m.name_is_unicode(), self.encoding);
                if m.meta.is_redirection {
                    if let (true, Some(link)) = (out.wants(&name), redirection(m)) {
                        send.send(self.link(name, time(m.meta.modification_time()), link)).map_err(hang_up)?;
                    }
                    return Ok(ExtractionDecision::Skip);
                }
                let (sink, wanted) = start(name, m.meta.is_directory, time(m.meta.modification_time()))?;
                Ok(match wanted || (self.solid && !m.meta.is_directory) {
                    _ if stopped.load(Relaxed) => ExtractionDecision::Stop,
                    true if !m.meta.is_directory => ExtractionDecision::Extract(Box::new(sink)),
                    _ => ExtractionDecision::Skip,
                })
            };
            let options = options.with_member_error_handler(&failed);
            guarded(|| self.volumes[0].extract_with_control(options, decide).map(drop))
        } else if partial && !self.solid && wanted().all(|(_, e)| in_memory(e)) && self.no_links(out) {
            // Goes straight to the volumes that matter.
            self.entries.iter().enumerate().filter(|(_, e)| out.wants(&e.info.name)).try_for_each(|(i, e)| {
                let options = options.with_max_total_output_bytes(IN_MEMORY);
                guarded(|| {
                    let mut sink = start(e.info.name.clone(), e.info.is_dir, e.info.modified)?.0;
                    if e.has_data {
                        let data = rars::read_volume_member_at_with_options(&self.volumes, i, options)?;
                        sink.write_all(&data.unwrap_or_default())?;
                        sink.flush()?;
                    }
                    Ok(())
                })
                .or_else(|error| match error {
                    Error::Password { .. } => Err(error),
                    _ => send.send(News::Failed { name: e.info.name.clone(), error }).map_err(|_| Error::Cancelled),
                })
            })
        } else {
            let options = options.with_member_error_handler(&failed);
            let open = |m: &rars::ExtractedEntryMeta| -> rars::Result<Box<dyn Write>> {
                let name = name(&m.name, m.name_is_unicode, self.encoding);
                let sink = start(name, m.is_directory, time(m.modified))?.0;
                // There is no way to ask this one to stop, so an error has to do.
                if stopped.load(Relaxed) { Err(rars::Error::Cancelled) } else { Ok(Box::new(sink)) }
            };
            let link = |m: &rars::ExtractedEntryMeta, link: ExtractedLink| {
                let name = name(&m.name, m.name_is_unicode, self.encoding);
                if out.wants(&name) {
                    send.send(self.link(name, time(m.modified), link)).map_err(hang_up)?;
                }
                Ok(())
            };
            guarded(|| match self.volumes.as_slice() {
                [one] => one.extract_with_links(options, open, link),
                all => rars::extract_volumes_with_links(all, options, open, link),
            })
        };
        if stopped.load(Relaxed) { Ok(()) } else { result }
    }

    fn no_links(&self, out: &Output) -> bool {
        !self.entries.iter().any(|e| !e.has_data && !e.info.is_dir && out.wants(&e.info.name))
    }

    /// Files with equal contents may be stored once. Real links are never created.
    fn link(&self, name: String, modified: Option<SystemTime>, link: ExtractedLink) -> News {
        match link {
            ExtractedLink::HardLink { target } | ExtractedLink::FileCopy { target } => {
                News::Copy(Copy { name, of: String::from_utf8_lossy(target).into_owned(), modified })
            }
            _ => News::Failed { name, error: Error::Unsupported("links inside archives are not created".into()) },
        }
    }
}

/// What a link in a RAR 5 file points to.
fn redirection(m: &ArchiveMember) -> Option<ExtractedLink<'_>> {
    let rars::ArchiveMemberDetail::Rar50Plus { redirection: Some(r), .. } = &m.detail else { return None };
    let target = r.target_name.as_slice();
    Some(match r.redirection_type {
        4 => ExtractedLink::HardLink { target },
        5 => ExtractedLink::FileCopy { target },
        _ => ExtractedLink::Junction { target },
    })
}

fn name(raw: &[u8], unicode: bool, encoding: NameEncoding) -> String {
    names::decode(raw, if unicode { NameEncoding::Utf8 } else { encoding })
}

/// Our end of the line to the library. Reading from it gives the current file's data.
struct Inbox {
    news: Receiver<News>,
    /// Belongs to whatever comes after the current file.
    waiting: Option<News>,
    /// Why the current file broke off.
    error: Option<Error>,
}

impl Inbox {
    fn take_all(&mut self, taker: &mut Taker, copies: &mut Vec<Copy>) -> Result<()> {
        while let Some(news) = self.waiting.take().or_else(|| self.news.recv().ok()) {
            match news {
                News::Start { name, modified, is_dir } => {
                    let Some(path) = taker.out.accept(&name, is_dir) else { continue };
                    let result = match is_dir {
                        true => taker.out.make_dir(&path),
                        false => taker.file(
                            path,
                            None,
                            modified,
                            &mut InboxReader { inbox: self, now: Vec::new(), at: 0, done: false },
                        ),
                    };
                    let result = match (result, self.error.take()) {
                        (Err(e), Some(why)) if !e.is_fatal() => Err(why),
                        (result, _) => result,
                    };
                    taker.out.settle(&name, result)?;
                }
                // The rest of a file that was refused or skipped still counts against the limits.
                News::Data(data) => taker.out.skip(data.len())?,
                News::Skipped(n) => taker.out.skip(n)?,
                News::Done => {}
                News::Failed { name, error } => taker.out.settle(&name, Err(error))?,
                News::Copy(copy) => copies.push(copy),
            }
        }
        Ok(())
    }
}

struct InboxReader<'a> {
    inbox: &'a mut Inbox,
    now: Vec<u8>,
    at: usize,
    done: bool,
}

impl Read for InboxReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.now.len() && !self.done {
            match self.inbox.news.recv() {
                Ok(News::Data(data)) => (self.now, self.at) = (data, 0),
                Ok(News::Done) => self.done = true,
                Ok(News::Failed { error, .. }) => {
                    self.inbox.error = Some(error);
                    return Err(io::ErrorKind::InvalidData.into());
                }
                other => {
                    self.inbox.waiting = other.ok();
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
        let n = (self.now.len() - self.at).min(buf.len());
        buf[..n].copy_from_slice(&self.now[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
