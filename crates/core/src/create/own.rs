// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Writes Shoko's own format, see `own.rs`.

use super::{CreateOptions, CreateReport, Problems, Sink, Source, note, read_small, write_output};
use crate::own::group::{FULL, Group, Packed};
use crate::own::look::{Span, clip, spans};
use crate::own::open::{self, Left, Opened, Spot, assemble};
use crate::own::seal::{Lock, new_salt};
use crate::own::team::Team;
use crate::own::{self, Content, Entry, List, PIECE, START, Start, repair, short};
use crate::platform::read_exact_at;
use crate::{Control, Error, Limits, Result, pipeline, sevenz};
use sha2::{Digest, Sha256};
use shoko_words::tr;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// Opened, one piece of a file may become this big. Whatever would go past it stays shut.
const MOST_OPENED: usize = 192 << 20;

/// A whole file, or a piece of a big one.
struct Piece {
    /// Its place in the list of files.
    entry: usize,
    source: Source,
    big: Option<Big>,
}

struct Big {
    file: Arc<File>,
    offset: u64,
    len: usize,
    /// What the start of the file says about all of it.
    spans: Arc<Vec<Span>>,
}

struct Loaded {
    entry: usize,
    data: Vec<u8>,
    hash: [u8; 32],
    big: Option<Big>,
}

/// A group on its way, and what it brings: the pieces in it, and how many bytes were read for it.
struct Job {
    group: Group,
    contents: Vec<Content>,
    read: u64,
}

struct Reader<'a> {
    team: &'a Team<'a>,
    problems: &'a Problems,
    entries: Vec<Entry>,
    seen: HashMap<[u8; 32], u32>,
    count: u32,
    job: Job,
}

pub fn create_shoko(
    output: &Path,
    inputs: &[PathBuf],
    options: &CreateOptions,
    control: &Control,
) -> Result<CreateReport> {
    write_output(output, inputs, options, control, |mut sources, writer, problems| {
        // No other program could open it if Shoko can't.
        let limits = Limits::default();
        limits.check_entries(sources.len() as u64)?;
        let (strong, locked, repair) = (options.strong, options.password.is_some(), options.repair);
        let mut start = Start { strong, locked, repair, ..Default::default() };
        let mut lock = None;
        if let Some(password) = &options.password {
            start.salt = new_salt()?;
            lock = Some(Lock::new(password, &start.salt)?);
        }
        // Alike files side by side. If they need more than one group, different states of a file have to be close as well.
        let far = sources.iter().map(|s| s.size).sum::<u64>() > FULL as u64 / 2;
        let key = |s: &Source| {
            let (folder, name) = s.name.rsplit_once('/').unwrap_or(("", &s.name));
            let ext = name.rsplit_once('.').map_or("", |n| n.1);
            (
                !s.is_dir,
                ext.to_lowercase(),
                if far { name.to_lowercase() } else { String::new() },
                folder.to_owned(),
                name.to_owned(),
            )
        };
        sources.sort_by_cached_key(key);

        let budget = sevenz::pack_budget();
        let team = Team::new(control, budget);
        let mut list = List::default();
        let mut at = START as u64;
        let mut put = |writer: &mut BufWriter<Sink>, with: &[u8], mut data: Vec<u8>| -> Result<(u64, u64)> {
            if let Some(lock) = &lock {
                lock.lock(at, with, &mut data)?;
            }
            writer.write_all(&data).map_err(|e| Error::io(output, e))?;
            at += data.len() as u64;
            Ok((at - data.len() as u64, data.len() as u64))
        };
        writer.write_all(&[0; START]).map_err(|e| Error::io(output, e))?;

        let mut reader = Reader {
            team: &team,
            problems,
            entries: Vec::with_capacity(sources.len()),
            seen: HashMap::new(),
            count: 0,
            job: Job { group: Group::default(), contents: Vec::new(), read: 0 },
        };
        let entries = &mut list.entries;
        pipeline::run(
            // While one group's last blocks are packed, the next one begins.
            if budget > 8 << 30 { 2 } else { 1 },
            true,
            |send| {
                reader.read(sources, send)?;
                *entries = reader.entries;
                Ok(())
            },
            || (),
            |(), job: Job| {
                let size = job.group.data.len().max(1) as u64;
                let counted = AtomicU64::new(0);
                let done = |n: usize| {
                    let part = (u128::from(job.read) * n as u128 / u128::from(size)) as u64;
                    counted.fetch_add(part, Relaxed);
                    control.bytes_done.fetch_add(part, Relaxed);
                };
                let contents = job.group.contents.len();
                let packed = job.group.pack(options.strong, &team, done)?;
                control.bytes_done.fetch_add(job.read.saturating_sub(counted.into_inner()), Relaxed);
                Ok((packed, contents, job.contents))
            },
            |next| {
                while let Some((Packed { head, blocks }, count, mut contents)) = next()? {
                    let plain = head.len() as u64;
                    let head = zstd::bulk::compress(&head, 9).map_err(Error::corrupt)?;
                    let packed = head.len() as u64;
                    let (at, _) = put(&mut *writer, &[], head)?;
                    for b in blocks {
                        control.check()?;
                        put(&mut *writer, &[], b)?;
                    }
                    list.groups.push(own::Group { at, packed, plain, contents: count });
                    list.contents.append(&mut contents);
                }
                Ok(())
            },
        )?;

        list.check(&limits)?;
        let plain = list.write();
        start.list_plain = plain.len() as u64;
        let packed = zstd::bulk::compress(&plain, 12).map_err(Error::corrupt)?;
        if lock.is_none() {
            start.sum = short(&Sha256::digest(&packed));
        }
        (start.list_at, start.list_packed) = put(&mut *writer, &start.signed(), packed)?;
        writer.seek(SeekFrom::Start(0)).map_err(|e| Error::io(output, e))?;
        writer.write_all(&start.write()).map_err(|e| Error::io(output, e))?;
        if options.repair {
            writer.flush().map_err(|e| Error::io(output, e))?;
            repair::protect(writer.get_mut(), start.list_at + start.list_packed, output, control)?;
        }
        let size = |e: &Entry| e.contents.iter().map(|&c| list.contents[c as usize].len as u64).sum::<u64>();
        let files = list.entries.iter().filter(|e| !e.is_dir);
        Ok((files.clone().count() as u64, files.map(size).sum()))
    })
}

impl Reader<'_> {
    fn read(&mut self, sources: Vec<Source>, send: &mut dyn FnMut(Job) -> Result<()>) -> Result<()> {
        // Read and opened at once. Opened files can be a few times bigger.
        let most = (sevenz::pack_budget() / 32).clamp(32 << 20, FULL as u64);
        let (mut batch, mut size) = (Vec::new(), 0);
        for mut source in sources {
            if source.is_dir {
                self.enter(&source);
                continue;
            }
            if source.size > PIECE as u64 {
                // Opened here so an unreadable file is skipped cleanly before any of it is packed.
                let mut head = Vec::new();
                let opened = File::open(&source.path).and_then(|f| {
                    let len = f.metadata()?.len();
                    head.resize(len.min(PIECE as u64) as usize, 0);
                    read_exact_at(&f, &mut head, 0)?;
                    Ok((Arc::new(f), len))
                });
                let (file, len) = match opened {
                    Ok(o) => o,
                    Err(e) => {
                        note(self.problems, &source, e);
                        continue;
                    }
                };
                source.size = len;
                let spans = Arc::new(spans(&head, len));
                drop(head);
                let entry = self.enter(&source);
                for offset in (0..len).step_by(PIECE) {
                    let len = (len - offset).min(PIECE as u64);
                    if size + len > most && !batch.is_empty() {
                        self.batch(std::mem::take(&mut batch), send)?;
                        size = 0;
                    }
                    size += len;
                    let big = Big { file: file.clone(), offset, len: len as usize, spans: spans.clone() };
                    batch.push(Piece { entry, source: source.clone(), big: Some(big) });
                }
                continue;
            }
            if (size + source.size > most || batch.len() >= 20_000) && !batch.is_empty() {
                self.batch(std::mem::take(&mut batch), send)?;
                size = 0;
            }
            size += source.size;
            let entry = self.enter(&source);
            batch.push(Piece { entry, source, big: None });
        }
        self.batch(batch, send)?;
        // Files that could not be read have no name any more.
        self.entries.retain(|e| !e.name.is_empty());
        self.flush(send)
    }

    fn enter(&mut self, source: &Source) -> usize {
        let Source { name, mtime, is_dir, .. } = source.clone();
        self.entries.push(Entry { name, is_dir, mtime, contents: Vec::new() });
        self.team.control.files_done.fetch_add(1, Relaxed);
        self.entries.len() - 1
    }

    fn batch(&mut self, batch: Vec<Piece>, send: &mut dyn FnMut(Job) -> Result<()>) -> Result<()> {
        let team = self.team;
        let problems = self.problems;
        let loaded = team.each(
            batch,
            |_| 0,
            |Piece { entry, source, big }| {
                team.control.set_current(&source.name);
                let mut data = Vec::new();
                match &big {
                    Some(b) => {
                        data.resize(b.len, 0);
                        read_exact_at(&b.file, &mut data, b.offset).map_err(|e| Error::io(&source.path, e))?;
                        let last = b.offset + b.len as u64 == source.size;
                        if last && b.file.metadata().is_ok_and(|m| m.len() != source.size) {
                            note(problems, &source, std::io::Error::other(tr("changed while it was being packed")));
                        }
                    }
                    None => {
                        let read = read_small(&source, &mut data).and_then(|()| match data.len() > PIECE {
                            true => Err(std::io::Error::other(tr("it grew too much while it was being packed"))),
                            false => Ok(()),
                        });
                        if let Err(e) = read {
                            note(problems, &source, e);
                            return Ok((entry, None));
                        }
                    }
                }
                let hash = Sha256::digest(&data).into();
                Ok((entry, Some(Loaded { entry, data, hash, big })))
            },
        )?;

        // What is there already is only named again.
        let mut new = Vec::new();
        for (entry, loaded) in loaded {
            let Some(l) = loaded else {
                self.entries[entry].name.clear();
                continue;
            };
            if l.data.is_empty() {
                continue;
            }
            let own = &mut self.entries[l.entry].contents;
            // Unpacking goes through the pieces in order, so a file can't go back to an older one.
            match self.seen.get(&l.hash).filter(|c| own.last().is_none_or(|last| last <= c)) {
                Some(&c) => {
                    own.push(c);
                    team.control.bytes_done.fetch_add(l.data.len() as u64, Relaxed);
                }
                None => {
                    self.seen.insert(l.hash, self.count);
                    own.push(self.count);
                    self.count += 1;
                    new.push(l);
                }
            }
        }

        // Small files can open to huge ones, and all of a batch are in memory at once. What doesn't fit stays closed.
        let all = AtomicUsize::new((sevenz::pack_budget() / 4).try_into().unwrap_or(usize::MAX));
        let lefts: Vec<Left> = new.iter().map(|_| Left::new(MOST_OPENED, &all)).collect();
        let found = team.each(new.iter().collect(), |_| 0, |l| Ok(open::spots(&l.data)))?;
        let jobs: Vec<(usize, Spot)> =
            found.iter().enumerate().flat_map(|(i, f)| f.iter().map(move |s| (i, *s))).collect();
        let opened = team.each(jobs, |(_, s)| s.need(), |(i, s)| Ok(s.open(&new[i].data, &lefts[i])))?;
        let mut opened = opened.into_iter();
        let parts: Vec<_> = new
            .into_iter()
            .zip(found)
            .map(|(l, spots)| (opened.by_ref().take(spots.len()).collect(), l, spots))
            .collect();
        let done = team.each(
            parts,
            |_| 0,
            |(ones, l, spots): (Vec<_>, Loaded, Vec<Spot>)| {
                let content = Content { len: l.data.len(), sum: short(&l.hash) };
                let segs = |b: &[u8]| match &l.big {
                    Some(big) => clip(&big.spans, b, big.offset),
                    None => crate::own::look::look(b),
                };
                Ok((content, assemble(l.data, &spots, ones, segs)))
            },
        )?;
        for (content, opened) in done {
            self.add(content, opened, send)?;
        }
        Ok(())
    }

    fn add(&mut self, content: Content, opened: Opened, send: &mut dyn FnMut(Job) -> Result<()>) -> Result<()> {
        // Both what is packed and what it becomes again: unpacking holds a whole group.
        let closed = self.job.read as usize + content.len;
        if self.job.group.data.len() + opened.data.len() > FULL || closed > 2 * FULL {
            self.flush(send)?;
        }
        self.job.read += content.len as u64;
        self.job.contents.push(content);
        self.job.group.add(opened);
        Ok(())
    }

    fn flush(&mut self, send: &mut dyn FnMut(Job) -> Result<()>) -> Result<()> {
        if self.job.contents.is_empty() {
            return Ok(());
        }
        let empty = Job { group: Group::default(), contents: Vec::new(), read: 0 };
        send(std::mem::replace(&mut self.job, empty))
    }
}
