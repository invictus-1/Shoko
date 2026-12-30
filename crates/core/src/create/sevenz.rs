// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! 7z writing.

use super::{CreateOptions, CreateReport, Problems, Source, looks_compressible, note, read_small, write_output};
use crate::own::team::Team;
use crate::sevenz::{pack_budget, packers_for};
use crate::{Control, Error, Result, pipeline};
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options, PpmdOptions};
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod};
use sevenz_rust2::{PreparedBlock, SourceReader, prepare_block};
use shoko_words::tr;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, SystemTime};

mod programs;
mod together;

enum Packed {
    Plain(PreparedBlock),
    /// Described by us, see `programs`.
    Own(programs::Block, Vec<Source>),
}

/// Files compressed together, so they can share what they have in common.
struct Solid {
    sources: Vec<Source>,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Plain,
    Text,
    Program,
    /// Already compressed by itself.
    Packed,
}

impl Kind {
    fn of(extension: &str) -> Kind {
        const PROGRAM: &[&str] = &["exe", "dll", "sys", "ocx", "pyd", "node"];
        const PACKED: &[&str] = &[
            "7z", "aac", "apk", "avi", "avif", "bz2", "cab", "cbz", "docx", "epub", "flac", "gif", "gz", "heic", "jar",
            "jpeg", "jpg", "jxl", "m4a", "m4v", "mkv", "mov", "mp3", "mp4", "mpg", "ogg", "opus", "png", "pptx", "rar",
            "webm", "webp", "whl", "woff", "woff2", "xlsx", "xz", "zip", "zst",
        ];
        const TEXT: &[&str] = &[
            "ass", "bat", "c", "cc", "cfg", "cpp", "cs", "css", "csv", "go", "h", "hpp", "htm", "html", "ini", "java",
            "js", "json", "jsonl", "jsx", "kt", "log", "lua", "md", "php", "ps1", "py", "rb", "rs", "rst", "sh", "sql",
            "srt", "svg", "swift", "tex", "toml", "ts", "tsv", "tsx", "txt", "vtt", "vue", "xaml", "xml", "yaml",
            "yml",
        ];
        if TEXT.contains(&extension) {
            Kind::Text
        } else if PROGRAM.contains(&extension) {
            Kind::Program
        } else if PACKED.contains(&extension) {
            Kind::Packed
        } else {
            Kind::Plain
        }
    }
}

/// Feeds the compressor while counting progress and watching for cancel.
struct Counted<'a, R> {
    from: R,
    name: &'a str,
    started: bool,
    /// False on a second attempt, so progress does not count the same data twice.
    count: bool,
    control: &'a Control,
}

impl<'a, R> Counted<'a, R> {
    fn new(from: R, name: &'a str, control: &'a Control) -> Self {
        Counted { from, name, started: false, count: true, control }
    }
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.control.check().map_err(std::io::Error::other)?;
        if !self.started {
            self.started = true;
            self.control.set_current(self.name);
        }
        let n = self.from.read(buf)?;
        if self.count {
            self.control.bytes_done.fetch_add(n as u64, Relaxed);
        }
        Ok(n)
    }
}

fn entry_7z(source: &Source, has_data: bool) -> ArchiveEntry {
    let mut entry = match source.is_dir {
        true => ArchiveEntry::new_directory(&source.name),
        false => ArchiveEntry::new_file(&source.name),
    };
    entry.has_stream = has_data;
    if let Ok(time) = (SystemTime::UNIX_EPOCH + Duration::from_secs(source.mtime)).try_into() {
        entry.last_modified_date = time;
        entry.has_last_modified_date = true;
    }
    entry.has_windows_attributes = true;
    entry.windows_attributes = if source.is_dir { 0x10 } else { 0x20 };
    entry
}

/// Dictionary and solid block size for a level.
fn sizes_7z(level: u32) -> (u32, u64) {
    let dictionary: u32 = match level {
        0..=2 => 1 << 20,
        3..=4 => 4 << 20,
        5..=6 => 32 << 20,
        7..=8 => 64 << 20,
        _ => 128 << 20,
    };
    (dictionary, (u64::from(dictionary) * 4).clamp(16 << 20, 256 << 20))
}

/// Slow but small. Files up to the block size are grouped by type and the groups are compressed
/// side by side; bigger ones are cut into pieces by the compressor itself.
pub fn create_7z(
    output: &Path,
    inputs: &[PathBuf],
    options: &CreateOptions,
    control: &Control,
) -> Result<CreateReport> {
    let level = options.lzma_level.clamp(1, 9);
    let (dictionary, block) = sizes_7z(level);
    let failed = |e: sevenz_rust2::Error| match (control.check(), e) {
        (Err(cancelled), _) => cancelled,
        (_, sevenz_rust2::Error::Io(e, _)) => Error::io(output, e),
        (_, e) => Error::corrupt(e),
    };
    // As slow to guess as 7-Zip's own archives (19), said here so a change in the library can't weaken it.
    let key = options.password.as_ref().map(|p| {
        let mut aes = AesEncoderOptions::new(p.text().into());
        aes.num_cycles_power = 19;
        aes
    });
    // Everything written goes through here. The key is shared, the library starts each block at a new random point.
    let lock = |mut methods: Vec<EncoderConfiguration>| {
        if let Some(key) = &key {
            methods.insert(0, key.clone().into());
        }
        methods
    };
    let squeeze = |size: u64| {
        let mut lzma = Lzma2Options::from_level(level);
        lzma.set_dictionary_size(fitting(size, dictionary));
        if level == 9 {
            lzma.set_nice_len(273);
        }
        vec![lzma.into()]
    };
    let store = || vec![EncoderConfiguration::new(EncoderMethod::COPY)];

    // The memory was shared out before.
    let team = Team::new(control, u64::MAX);
    let solid = |buf: &mut Vec<u8>,
                 group: Solid,
                 problems: &Problems,
                 cores: usize,
                 memory: u64|
     -> Result<(Option<Packed>, _)> {
        let (mut sources, mut files, mut empty) = (Vec::new(), Vec::new(), Vec::new());
        for source in group.sources {
            control.check()?;
            match read_small(&source, buf) {
                Err(e) => note(problems, &source, e),
                Ok(()) if buf.is_empty() => empty.push(entry_7z(&source, false)),
                Ok(()) => {
                    files.push(std::mem::take(buf));
                    sources.push(source);
                }
            }
        }
        if files.is_empty() {
            return Ok((None, empty));
        }
        let pointless = group.kind == Kind::Packed && !files.iter().any(|f| sample_shrinks(f));
        let size: u64 = files.iter().map(|f| f.len() as u64).sum();
        let mut methods = if pointless { store() } else { squeeze(size) };
        if group.kind == Kind::Program {
            methods.push(EncoderMethod::BCJ_X86_FILTER.into());
        }
        let pack = |methods, count| {
            let entries = sources.iter().map(|s| entry_7z(s, true)).collect();
            let readers = files.iter().zip(&sources);
            let readers = readers.map(|(f, s)| Counted { count, ..Counted::new(f.as_slice(), &s.name, control) });
            prepare_block(Arc::new(lock(methods)), entries, readers.map(SourceReader::new).collect()).map_err(failed)
        };
        // What is written by hand is written without encryption. Below level 5 LZMA looks for repeats in a simpler way,
        // with smaller blocks, which keep all cores busy as they are.
        let dictionary = fitting(size, dictionary);
        let cores = match key.is_none() && level >= 5 && !pointless {
            true => together::cores(size as usize, dictionary as usize, cores, memory),
            false => 0,
        };
        // The better filter for programs is one of these.
        if group.kind == Kind::Program && key.is_none() {
            let block = programs::pack(&files, level, dictionary, cores, &team)?;
            return Ok((Some(Packed::Own(block, sources)), empty));
        }
        let together = || {
            control.set_current(sources.first().map_or("", |s| &s.name));
            let mut lzma = lzma_rust2::LzmaOptions::with_preset(level);
            lzma.dict_size = dictionary;
            if level == 9 {
                lzma.nice_len = 273;
            }
            programs::plain(&files, &lzma, cores, &team, &|n| {
                control.bytes_done.fetch_add(n, Relaxed);
            })
        };
        if level < 9 || group.kind != Kind::Text {
            if cores > 0 {
                let block = together()?;
                return Ok((Some(Packed::Own(block, sources)), empty));
            }
            return Ok((Some(Packed::Plain(pack(methods, true)?)), empty));
        }
        // PPMd often beats LZMA on text, but not always. With time to spare, try both.
        let memory = size.saturating_mul(8).clamp(16 << 20, 256 << 20) as u32;
        let ppmd = |order| pack(vec![PpmdOptions::from_order_memory_size(order, memory).into()], false);
        let tries = std::thread::scope(|scope| {
            let others = [8, 24].map(|order| scope.spawn(move || ppmd(order)));
            let first = if cores > 0 { together().map(Err) } else { pack(methods, true).map(Ok) };
            let others = others.map(|t| t.join().unwrap_or_else(|_| Err(Error::corrupt(tr("PPMd failed")))));
            first.and_then(|first| Ok((first, others.into_iter().collect::<Result<Vec<_>>>()?)))
        });
        let (first, others) = tries?;
        let best = others.into_iter().min_by_key(PreparedBlock::compressed_len);
        let best = match (first, best) {
            (Err(own), Some(other)) if other.compressed_len() < own.packed => Packed::Plain(other),
            (Err(own), _) => Packed::Own(own, sources),
            (Ok(first), Some(other)) if other.compressed_len() < first.compressed_len() => Packed::Plain(other),
            (Ok(first), _) => Packed::Plain(first),
        };
        Ok((Some(best), empty))
    };

    write_output(output, inputs, options, control, |sources, writer, problems| {
        let (big, small): (Vec<_>, Vec<_>) = sources.into_iter().partition(|s| s.size > block);
        let most = big.iter().chain(&small).map(|s| s.size).sum::<u64>().min(block);
        let workers = packers_for(u64::from(fitting(most, dictionary)) * 12 + most);
        // Smaller blocks keep more cores busy. Below three dictionaries the archive starts to grow.
        let total: u64 = small.iter().map(|s| s.size).sum();
        let solid_size = (total / workers as u64).clamp(block.min(u64::from(dictionary) * 3), block);
        let mut groups = Vec::new();
        group_7z(small, solid_size, &mut |group| {
            groups.push(group);
            Ok(())
        })?;
        // Many blocks keep all cores busy by themselves. Of a few, each gets cores by its size.
        let workers = workers.min(groups.len()).max(1);
        let memory = pack_budget() / workers as u64;
        let at_once = total.min(solid_size * workers as u64).max(1);
        let cores = |group: &Solid| {
            let size: u64 = group.sources.iter().map(|s| s.size).sum();
            (pipeline::threads() as u64 * size).div_ceil(at_once) as usize
        };
        let mut files = 0;
        let mut archive = ArchiveWriter::new(writer).map_err(failed)?;
        pipeline::run(
            workers,
            true,
            |send| groups.into_iter().try_for_each(send),
            Vec::new,
            |buf, group| {
                let cores = cores(&group);
                solid(buf, group, problems, cores, memory)
            },
            |next| {
                while let Some((block, empty)) = next()? {
                    for entry in empty {
                        files += u64::from(!entry.is_directory);
                        archive.push_archive_entry(entry, None::<&[u8]>).map_err(failed)?;
                    }
                    match block {
                        Some(Packed::Plain(block)) => {
                            files += block.len() as u64;
                            archive.push_prepared_block(block).map_err(failed)?;
                        }
                        Some(Packed::Own(block, sources)) => {
                            files += sources.len() as u64;
                            block.add_to(&mut archive, &sources).map_err(failed)?;
                        }
                        None => {}
                    }
                    control.files_done.store(files, Relaxed);
                }
                Ok(())
            },
        )?;
        for source in big {
            let opened = File::open(&source.path).and_then(|f| f.metadata().map(|m| (f, m.len())));
            let (mut file, size) = match opened {
                Ok(f) => f,
                Err(e) => {
                    note(problems, &source, e);
                    continue;
                }
            };
            let methods = if looks_compressible(&file, size) {
                // Shorter pieces keep more cores busy and cost a single file very little.
                let piece = (size / workers as u64).clamp(dictionary.into(), block);
                let mut lzma = Lzma2Options::from_level_mt(level, workers as u32, piece);
                lzma.set_dictionary_size(dictionary);
                vec![lzma.into()]
            } else {
                store()
            };
            archive.set_content_methods(lock(methods));
            // Sampling moves the read position on Windows.
            file.rewind().map_err(|e| Error::io(&source.path, e))?;
            let from = Counted::new(std::io::BufReader::with_capacity(1 << 20, file), &source.name, control);
            let written = archive.push_archive_entry(entry_7z(&source, true), Some(from)).map_err(failed)?.size;
            if written != size {
                note(problems, &source, std::io::Error::other(tr("changed while it was being packed")));
            }
            files += 1;
            control.files_done.store(files, Relaxed);
        }
        // Also decides how the file list is written: encrypted if there is a password.
        archive.set_content_methods(lock(store()));
        archive.finish().map_err(|e| Error::io(output, e))?;
        Ok((files, control.bytes_done.load(Relaxed)))
    })
}

/// Puts similar files next to each other and cuts the list into blocks.
fn group_7z(small: Vec<Source>, block: u64, send: &mut dyn FnMut(Solid) -> Result<()>) -> Result<()> {
    let key = |s: Source| {
        let file_name = s.name.rsplit('/').next().unwrap_or_default();
        let extension = file_name.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
        (Kind::of(&extension), extension, s)
    };
    let mut small: Vec<_> = small.into_iter().map(key).collect();
    small.sort_by(|(k, e, s), (k2, e2, s2)| (k, e, &s.name).cmp(&(k2, e2, &s2.name)));
    let (mut group, mut size) = (Solid { sources: Vec::new(), kind: Kind::Plain }, 0);
    for (kind, _, source) in small {
        if !group.sources.is_empty() && (group.kind != kind || size + source.size > block) {
            send(std::mem::replace(&mut group, Solid { sources: Vec::new(), kind }))?;
            size = 0;
        }
        group.kind = kind;
        size += source.size;
        group.sources.push(source);
    }
    if group.sources.is_empty() { Ok(()) } else { send(group) }
}

fn sample_shrinks(data: &[u8]) -> bool {
    let middle = data.len() / 2;
    let sample = &data[middle..data.len().min(middle + (64 << 10))];
    zstd::bulk::compress(sample, 1).map_or(true, |c| c.len() < sample.len() * 97 / 100)
}

/// A dictionary bigger than the data only wastes memory.
fn fitting(size: u64, dictionary: u32) -> u32 {
    size.next_power_of_two().clamp(1 << 16, dictionary.into()) as u32
}
