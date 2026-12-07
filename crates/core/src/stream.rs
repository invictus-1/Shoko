// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! For formats that are read front to back: entries come one at a time, and a pool writes the small
//! ones, because creating files is the slowest part on Windows.

use crate::output::{BUFFER, Output};
use crate::sanitize::SafePath;
use crate::{Error, Result, pipeline};
use std::io::{Chain, Cursor, Read, Take};
use std::time::SystemTime;

/// Files up to this size are handed to the pool.
const SMALL: u64 = 1 << 20;

pub(crate) struct Small {
    path: SafePath,
    data: Vec<u8>,
    modified: Option<SystemTime>,
}

pub(crate) struct Taker<'a> {
    pub out: &'a Output<'a>,
    send: &'a mut (dyn FnMut(Small) -> Result<()> + Send),
    buf: Vec<u8>,
}

impl Taker<'_> {
    /// Reads one file to its end. An error means its data is bad, or that the job has to stop.
    /// Trouble with writing it is reported here.
    pub fn file(
        &mut self,
        path: SafePath,
        size: Option<u64>,
        modified: Option<SystemTime>,
        from: &mut dyn Read,
    ) -> Result<()> {
        let mut data = Vec::with_capacity(size.unwrap_or(0).min(SMALL) as usize);
        let mut start: Take<&mut dyn Read> = from.take(SMALL + 1);
        start.read_to_end(&mut data).map_err(Error::corrupt)?;
        let wrong = || Error::Corrupt("its size is not what the archive says".into());
        if data.len() as u64 <= SMALL {
            if size.is_some_and(|s| s != data.len() as u64) {
                return Err(wrong());
            }
            return (self.send)(Small { path, data, modified });
        }
        let mut file = match self.out.create(&path) {
            Ok(Some(f)) => f,
            Ok(None) => return Ok(()),
            Err(e) => return self.out.settle(&path.to_string(), Err(e)),
        };
        let mut all: Chain<Cursor<Vec<u8>>, &mut dyn Read> = Cursor::new(data).chain(from);
        file.copy(&mut all, &mut self.buf, size.unwrap_or(u64::MAX), |_| {})?;
        if size.is_some_and(|s| s != file.written) {
            return Err(wrong());
        }
        file.finish(modified)
    }
}

/// Runs `feed`, which hands every wanted entry to the taker it gets.
pub(crate) fn unpack(out: &Output, feed: impl FnOnce(&mut Taker) -> Result<()> + Send) -> Result<()> {
    pipeline::run(
        256,
        false,
        |send| feed(&mut Taker { out, send, buf: vec![0; BUFFER] }),
        || (),
        |(), small: Small| {
            let write = || {
                let Some(mut file) = out.create(&small.path)? else { return Ok(()) };
                file.write(&small.data)?;
                file.finish(small.modified)
            };
            out.settle(&small.path.to_string(), write())
        },
        pipeline::drain,
    )
}
