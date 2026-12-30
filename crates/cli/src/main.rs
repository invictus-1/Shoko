// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

#![forbid(unsafe_code)]

use shoko_core::*;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const USAGE: &str = "\
shoko list    <archive>                   show what is inside
shoko test    <archive>                   check it without unpacking
shoko extract <archive> [--to DIR]        unpack (makes a folder unless the archive has one)
shoko zip     <output.zip> <files...>     compress for sharing
shoko 7z      <output.7z> <files...>      compress as small as possible, slow
shoko pack    <output.shoko> <files...>   compress in Shoko's own format, for Shoko only
shoko fast    <output.tar.zst> <files...> compress for yourself, fast
shoko add     <archive> <files...>        put files in, replacing ones with the same name
shoko delete  <archive> <names...>        take files out
shoko rename  <archive> <path> <new path> give a file or folder another name
shoko mkdir   <archive> <path>            make an empty folder
shoko convert <archive> <output>          pack it again as .zip, .7z, .tar.zst or .shoko
shoko repair  <archive>                   write a repaired copy beside a damaged .shoko

Options:
  --direct                        unpack straight into the folder
  --own                           always into a folder named after the archive
  --on-conflict rename|skip|overwrite
  --names auto|utf8|sjis|cp437    encoding of old filenames
  --level N                       compression level (zip and 7z 1-9, fast 1-19)
  --strong                        for .shoko: as small as possible, much slower
  --repair-data                   for .shoko: about 5 % bigger, so that damage can be repaired
  --password                      ask for a password (or read it from a pipe)
  --big                           allow archives that unpack to far more than their size
  --split MB                      cut a new archive into parts
  --quiet                         no progress line

A file whose name begins with -- needs its folder in front: .\\--name";

/// `println!` and its relatives end the program with an error when nobody reads on, as in `shoko list big.zip | head`.
macro_rules! say {
    ($($text:tt)*) => {{ let _ = writeln!(std::io::stdout(), $($text)*); }};
}
macro_rules! tell {
    ($($text:tt)*) => {{ let _ = write!(std::io::stderr(), $($text)*); }};
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            tell!("{message}\n");
            ExitCode::from(2)
        }
    }
}

/// `Ok(false)` means it finished, but some files had problems.
fn run() -> std::result::Result<bool, String> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().and_then(|c| c.into_string().ok()).ok_or(USAGE)?;
    let mut options = ExtractOptions::default();
    let mut create = CreateOptions::default();
    let (mut paths, mut to, mut quiet) = (Vec::<PathBuf>::new(), PathBuf::from("."), false);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{} needs a value", arg.display()));
        match arg.to_str() {
            Some("--to") => to = value()?.into(),
            Some("--direct") => options.destination = Destination::Direct,
            Some("--own") => options.destination = Destination::Own,
            Some("--password") => {
                tell!("Password: ");
                let mut line = String::new();
                #[cfg(windows)]
                let read = shoko_shell::unseen(|| std::io::stdin().read_line(&mut line));
                #[cfg(not(windows))]
                let read = std::io::stdin().read_line(&mut line);
                read.map_err(|e| e.to_string())?;
                tell!("\n");
                let password = Password::new(line.trim_end_matches(['\r', '\n']));
                if password.is_none() {
                    return Err("no password given".into());
                }
                (options.password, create.password) = (password.clone(), password);
            }
            Some("--quiet") => quiet = true,
            Some("--big") => options.limits.any_ratio(),
            Some("--split") => {
                let mb = value()?.to_str().and_then(|v| v.parse::<u32>().ok()).filter(|&n| n > 0).ok_or(USAGE)?;
                create.split = Some(u64::from(mb) * 1_000_000);
            }
            Some("--on-conflict") => {
                options.conflict = match value()?.to_str() {
                    Some("rename") => Conflict::Rename,
                    Some("skip") => Conflict::Skip,
                    Some("overwrite") => Conflict::Overwrite,
                    _ => return Err(USAGE.into()),
                }
            }
            Some("--names") => {
                options.encoding = match value()?.to_str() {
                    Some("auto") => NameEncoding::Auto,
                    Some("utf8") => NameEncoding::Utf8,
                    Some("sjis") => NameEncoding::ShiftJis,
                    Some("cp437") => NameEncoding::Cp437,
                    _ => return Err(USAGE.into()),
                }
            }
            Some("--strong") => create.strong = true,
            Some("--repair-data") => create.repair = true,
            Some("--level") => {
                let level = value()?.to_str().and_then(|v| v.parse::<u8>().ok()).ok_or(USAGE)?;
                create = CreateOptions {
                    zip_level: level.into(),
                    zstd_level: level.into(),
                    lzma_level: level.into(),
                    ..create
                };
            }
            Some(o) if o.starts_with("--") => return Err(format!("unknown option {o}\n\n{USAGE}")),
            _ => paths.push(arg.into()),
        }
    }
    let (first, rest) = paths.split_first().ok_or(USAGE)?;
    let control = Control::default();
    let started = Instant::now();
    #[cfg(windows)]
    shoko_core::set_free_memory(shoko_shell::free_memory());
    #[cfg(windows)]
    let left = if shoko_shell::raised() { Vec::new() } else { tidy_up() };
    #[cfg(not(windows))]
    let left = tidy_up();
    for l in left {
        tell!("{} Some of its work is still here: {}\n", l.what(), l.folder.display());
    }
    let why = |e: Error| match e {
        Error::Bomb(_) => format!("{e}. Add --big if you know where it comes from"),
        e => e.to_string(),
    };
    match command.as_str() {
        "list" => {
            let listing = list(first, &options, &control).map_err(why)?;
            let mut text = String::new();
            for e in &listing.entries {
                let size = if e.is_dir { String::new() } else { e.size.to_string() };
                let name: String = e.name.chars().map(|c| if c.is_control() { '\u{FFFD}' } else { c }).collect();
                text += &format!("{size:>14}  {name}\n");
            }
            say!("{text}{} entries", listing.entries.len());
            Ok(true)
        }
        "test" | "extract" => {
            let report = watch(&control, quiet, || match command.as_str() {
                "test" => test(first, &options, &control),
                _ => extract(first, &to, &options, &control),
            });
            let report = report.map_err(why)?;
            report.notes.iter().take(50).for_each(|n| say!("note: {n}"));
            let verb = match command.as_str() {
                "test" => "checked".into(),
                _ => format!("unpacked to {}", report.output.display()),
            };
            summary(&verb, report.files, report.bytes, started);
            Ok(problems(&report.problems))
        }
        "add" | "delete" | "rename" | "mkdir" if !rest.is_empty() => {
            let mut change = Change::default();
            let names: Vec<String> = rest.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
            match (command.as_str(), &names[..]) {
                ("add", _) => change.add = rest.to_vec(),
                ("delete", _) => change.remove = names.into_iter().collect(),
                ("rename", [from, to]) => change.rename = Some((from.clone(), to.clone())),
                ("mkdir", [path]) => {
                    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                    (change.folder, change.new_folder) = (folder.into(), Some(name.into()));
                }
                _ => return Err(USAGE.into()),
            }
            let report = watch(&control, quiet, || edit(first, &change, &options, &control)).map_err(why)?;
            say!("changed {}", report.output.display());
            Ok(problems(&report.problems))
        }
        "repair" if rest.is_empty() => {
            let done = watch(&control, quiet, || repair(first, &control)).map_err(why)?;
            match done.output {
                Some(copy) => summary(&format!("repaired as {}", copy.display()), 1, done.bytes, started),
                None => say!("nothing is damaged"),
            }
            Ok(true)
        }
        "convert" if let [output] = rest => {
            let name = output.to_string_lossy().to_lowercase();
            let make = match () {
                _ if name.ends_with(".zip") => create_zip,
                _ if name.ends_with(".7z") => create_7z,
                _ if name.ends_with(".tar.zst") => create_fast,
                _ if name.ends_with(".shoko") => create_shoko,
                _ => return Err(USAGE.into()),
            };
            let report = watch(&control, quiet, || convert(first, output, make, create, &options, &control));
            let report = report.map_err(why)?;
            report.notes.iter().take(50).for_each(|n| say!("note: {n}"));
            summary(&format!("created {}", report.output.display()), report.files, report.bytes_in, started);
            Ok(problems(&report.problems))
        }
        "zip" | "7z" | "fast" | "pack" if !rest.is_empty() => {
            let make = match command.as_str() {
                "zip" => create_zip,
                "7z" => create_7z,
                "pack" => create_shoko,
                _ => create_fast,
            };
            let report = watch(&control, quiet, || make(first, rest, &create, &control)).map_err(why)?;
            summary(&format!("created {}", report.output.display()), report.files, report.bytes_in, started);
            let percent = report.bytes_out as f64 * 100.0 / report.bytes_in.max(1) as f64;
            say!("{} bytes, {percent:.1}% of original", report.bytes_out);
            Ok(problems(&report.problems))
        }
        _ => Err(USAGE.into()),
    }
}

fn summary(what: &str, files: u64, bytes: u64, started: Instant) {
    let secs = started.elapsed().as_secs_f64();
    say!("{what}: {files} files, {bytes} bytes in {secs:.2}s ({:.0} MB/s)", bytes as f64 / 1e6 / secs);
}

fn problems(list: &[String]) -> bool {
    list.iter().take(50).for_each(|p| tell!("problem: {p}\n"));
    if list.len() > 50 {
        tell!("...and {} more problems\n", list.len() - 50);
    }
    list.is_empty()
}

/// Runs a job on another thread while showing its progress.
fn watch<T: Send>(control: &Control, quiet: bool, job: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let main = std::thread::current();
        let worker = scope.spawn(move || {
            let result = job();
            main.unpark();
            result
        });
        while !worker.is_finished() {
            std::thread::park_timeout(Duration::from_millis(100));
            if !quiet && !worker.is_finished() {
                let mb = |n: &std::sync::atomic::AtomicU64| n.load(Relaxed) / 1_000_000;
                let files = control.files_done.load(Relaxed);
                tell!("\r{:>7} of {} MB, {files} files   ", mb(&control.bytes_done), mb(&control.bytes_total));
            }
        }
        if !quiet {
            tell!("\r{:60}\r", "");
        }
        worker.join().unwrap_or_else(|p| std::panic::resume_unwind(p))
    })
}
