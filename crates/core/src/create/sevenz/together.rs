// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! LZMA2 with all cores on one block, which stays one block: everything in it may refer to everything before it.
//!
//! What repeats is looked for in rounds. Two places can only have something in common if their first two bytes are
//! the same, so each core takes some of all pairs of bytes and nobody has to wait for anybody. Then the round is cut
//! into pieces, and each core packs one, with what was found.

use crate::Result;
use crate::own::team::Team;
use lzma_rust2::{FoundMatches, LzmaOptions, encode_piece};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Each piece starts without knowing what is likely, which costs the archive about a hundredth at most, mostly far less, at this size.
const PIECE: usize = 1 << 20;
const LONGEST: usize = 273;
/// Behind the data, so that nobody has to look where it ends.
const SPARE: usize = 8;
/// One core alone does better without all this.
const FEWEST: usize = 3;

/// How many cores can work on a block of this size with this much memory. Zero if it isn't worth it.
pub(super) fn cores(size: usize, dictionary: usize, most: usize, memory: u64) -> usize {
    // More than the pieces there are would find nothing to do, and the second half of a core adds little.
    let most = most.min(16).min(size.div_ceil(PIECE));
    let fits = |n: &usize| need(size, dictionary, *n) <= memory;
    (FEWEST..=most).rev().find(fits).unwrap_or(0)
}

/// The data twice, the trees, and what is found in a round (measured: at most 64 bytes for each place).
pub(super) fn need(size: usize, dictionary: usize, cores: usize) -> u64 {
    let round = (cores * PIECE).min(size);
    (size * 2 + 8 * (dictionary + round).min(size) + 64 * round) as u64
}

/// The data has `SPARE` bytes behind it.
pub(super) fn whole(parts: impl Iterator<Item = impl AsRef<[u8]>>, size: usize) -> Arc<[u8]> {
    let mut all = Vec::with_capacity(size + SPARE);
    parts.for_each(|p| all.extend_from_slice(p.as_ref()));
    all.resize(size + SPARE, 0);
    all.into()
}

/// Packs what `whole` made. `done` hears how many bytes are packed.
pub(super) fn pack(
    data: Arc<[u8]>,
    options: &LzmaOptions,
    cores: usize,
    team: &Team,
    done: &(dyn Fn(u64) + Sync),
) -> Result<Vec<u8>> {
    let size = data.len() - SPARE;
    let round = cores * PIECE;
    let slots = (options.dict_size as usize + round).min(size);
    let trees: Vec<AtomicU32> = (0..slots * 2).map(|_| AtomicU32::new(0)).collect();
    let (shares, mut seekers) = share(&data[..size], cores);
    let shares = Arc::new(shares);
    let mut out = Vec::with_capacity(size / 3);
    for start in (0..size).step_by(round) {
        let range = start..size.min(start + round);
        let places: Vec<AtomicU32> = range.clone().map(|_| AtomicU32::new(0)).collect();
        let seek = |s: Seeker| s.seek(&data[..size], range.clone(), options, &shares, &trees, &places);
        let found = team.each(std::mem::take(&mut seekers), |_| 0, |s| Ok(seek(s)))?;
        let (back, lists): (Vec<_>, Vec<_>) = found.into_iter().unzip();
        seekers = back;
        let places = places.into_iter().map(AtomicU32::into_inner).collect();
        let found = Arc::new(Found { data: data.clone(), shares: shares.clone(), start, places, lists });
        let pieces: Vec<_> = range.clone().step_by(PIECE).map(|at| at..range.end.min(at + PIECE)).collect();
        let packed = team.each(
            pieces,
            |_| 0,
            |piece| {
                let mut told = |n| {
                    done(n);
                    team.control.check().map_err(std::io::Error::other)
                };
                encode_piece(data.clone(), piece, options, found.clone(), &mut told)
                    .map_err(|e| team.control.check().err().unwrap_or_else(|| super::programs::failed(e)))
            },
        )?;
        packed.iter().for_each(|p| out.extend_from_slice(p));
    }
    out.push(0);
    Ok(out)
}

fn pair(data: &[u8], at: usize) -> usize {
    usize::from(data[at]) << 8 | usize::from(data[at + 1])
}

/// Which seeker takes which pair of bytes, with about the same number of places for each.
fn share(data: &[u8], cores: usize) -> (Vec<u8>, Vec<Seeker>) {
    let mut many = vec![0u32; 1 << 16];
    data.windows(2).for_each(|w| many[usize::from(w[0]) << 8 | usize::from(w[1])] += 1);
    let mut order: Vec<usize> = (0..1 << 16).collect();
    order.sort_by_key(|&p| std::cmp::Reverse(many[p]));
    let (mut shares, mut load) = (vec![0u8; 1 << 16], vec![0usize; cores * 2]);
    for p in order {
        let least = (0..load.len()).min_by_key(|&s| load[s]).unwrap_or(0);
        shares[p] = least as u8;
        load[least] += many[p] as usize;
    }
    let seekers = load.iter().enumerate().map(|(i, &n)| Seeker::new(i as u8, n)).collect();
    (shares, seekers)
}

/// The latest places, all plus one: zero is none.
struct Seeker {
    share: u8,
    two: Vec<u32>,
    three: Vec<u32>,
    four: Vec<u32>,
    bits: u32,
}

impl Seeker {
    fn new(share: u8, places: usize) -> Seeker {
        let bits = places.max(1).ilog2().clamp(10, 22);
        Seeker { share, two: vec![0; 1 << 16], three: vec![0; 1 << 16], four: vec![0; 1 << bits], bits }
    }

    /// The same search as in LZMA's `bt4`: the last place with the same two and three bytes, and a tree of all with the
    /// same four. `trees` is a ring; what is still within the dictionary is never written over in the same round.
    fn seek(
        mut self,
        data: &[u8],
        range: Range<usize>,
        options: &LzmaOptions,
        shares: &[u8],
        trees: &[AtomicU32],
        places: &[AtomicU32],
    ) -> (Seeker, Vec<u32>) {
        let (nice, reach, slots) = (options.nice_len as usize, options.dict_size as usize, trees.len() / 2);
        let deep = 16 + nice / 2;
        // Never empty, so no list starts at zero.
        let mut list = vec![0u32];
        for at in range.start..range.end.min(data.len().saturating_sub(3)) {
            let two = pair(data, at);
            if shares[two] != self.share {
                continue;
            }
            let here = &data[at..data.len().min(at + LONGEST)];
            let four = u32::from_le_bytes([here[0], here[1], here[2], here[3]]);
            let three = ((four & 0xFF_FFFF).wrapping_mul(0x9E37_79B1) >> 16) as usize;
            let four = (four.wrapping_mul(0x9E37_79B1) >> (32 - self.bits)) as usize;
            let now = at as u32 + 1;
            let last_two = std::mem::replace(&mut self.two[two], now);
            let last_three = std::mem::replace(&mut self.three[three], now);
            let mut other = std::mem::replace(&mut self.four[four], now);

            let head = list.len();
            list.push(0);
            let near = |last: u32| (last != 0 && at + 1 - last as usize <= reach).then(|| last as usize - 1);
            let mut best = 0;
            if let Some(from) = near(last_two) {
                best = alike(here, &data[from..], 2);
                list.extend([best as u32, (at - from - 1) as u32]);
            }
            if last_three != last_two
                && best < nice
                && let Some(from) = near(last_three)
            {
                let len = alike(here, &data[from..], 0);
                if len > best && len > 2 {
                    best = len;
                    list.extend([len as u32, (at - from - 1) as u32]);
                }
            }
            // From here on only what is longer than three counts, as shorter ones were just found nearer.
            let only_plant = best >= nice;
            best = best.max(3);

            let limit = nice.min(here.len());
            let slot = at % slots;
            // Where the next smaller and the next larger one go, and how much of both is known to be the same.
            let (mut larger, mut smaller) = (&trees[slot * 2 + 1], &trees[slot * 2]);
            let (mut len_larger, mut len_smaller) = (0, 0);
            let mut left = deep;
            loop {
                let Some(from) = near(other).filter(|_| left > 0) else {
                    larger.store(0, Relaxed);
                    smaller.store(0, Relaxed);
                    break;
                };
                left -= 1;
                let back = at - from;
                let theirs = if slot >= back { slot - back } else { slot + slots - back };
                let there = &data[from..from + here.len()];
                let len = alike(here, there, len_larger.min(len_smaller));
                if !only_plant && len > best {
                    best = len;
                    list.extend([len as u32, (back - 1) as u32]);
                }
                if len >= limit {
                    smaller.store(trees[theirs * 2].load(Relaxed), Relaxed);
                    larger.store(trees[theirs * 2 + 1].load(Relaxed), Relaxed);
                    break;
                }
                if there[len] < here[len] {
                    smaller.store(other, Relaxed);
                    smaller = &trees[theirs * 2 + 1];
                    other = smaller.load(Relaxed);
                    len_smaller = len;
                } else {
                    larger.store(other, Relaxed);
                    larger = &trees[theirs * 2];
                    other = larger.load(Relaxed);
                    len_larger = len;
                }
            }
            let count = (list.len() - head) / 2;
            if count == 0 {
                list.truncate(head);
            } else {
                list[head] = count as u32;
                places[at - range.start].store(head as u32, Relaxed);
            }
        }
        (self, list)
    }
}

/// How long the two are the same, if the first `known` bytes are.
fn alike(a: &[u8], b: &[u8], known: usize) -> usize {
    let most = a.len().min(b.len());
    let (a, b) = (&a[..most], &b[..most]);
    let mut len = known;
    while let (Some(x), Some(y)) = (a[len..].first_chunk::<8>(), b[len..].first_chunk::<8>()) {
        let differ = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if differ != 0 {
            return len + differ.trailing_zeros() as usize / 8;
        }
        len += 8;
    }
    while len < most && a[len] == b[len] {
        len += 1;
    }
    len
}

struct Found {
    data: Arc<[u8]>,
    shares: Arc<Vec<u8>>,
    start: usize,
    /// For each place of the round where in the list of its seeker its matches are, or zero.
    places: Vec<u32>,
    /// A number of matches, then the length and the distance of each.
    lists: Vec<Vec<u32>>,
}

impl FoundMatches for Found {
    fn at(&self, pos: usize, len: &mut [u32], dist: &mut [i32]) -> usize {
        let head = self.places[pos - self.start] as usize;
        if head == 0 {
            return 0;
        }
        let list = &self.lists[usize::from(self.shares[pair(&self.data, pos)])];
        let count = list[head] as usize;
        let found = list[head + 1..head + 1 + 2 * count].as_chunks::<2>().0.iter();
        for ((m, len), dist) in found.zip(len).zip(dist) {
            (*len, *dist) = (m[0], m[1] as i32);
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Control;
    use std::io::Read;
    use std::sync::atomic::AtomicU64;

    /// Not random, but it looks like it.
    fn noise(size: usize, mut seed: u32) -> Vec<u8> {
        std::iter::repeat_with(|| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 11) as u8
        })
        .take(size)
        .collect()
    }

    /// Words from a short list, some of them long, so that much repeats and nothing for long.
    fn words(size: usize) -> Vec<u8> {
        let list = noise(4000, 7);
        let picks = noise(size, 9);
        let mut all = Vec::with_capacity(size + 300);
        for p in picks.as_chunks::<3>().0 {
            let at = (usize::from(p[0]) << 4 | usize::from(p[1] & 15)) % 3700;
            all.extend(&list[at..at + if p[2] == 0 { 300 } else { usize::from(p[2] % 11) + 1 }]);
            if all.len() >= size {
                break;
            }
        }
        all.resize(size, b' ');
        all
    }

    fn there_and_back(data: &[u8], dictionary: u32, nice: u32, cores: usize) -> usize {
        let control = Control::default();
        let team = Team::new(&control, u64::MAX);
        let mut options = LzmaOptions::with_preset(5);
        (options.dict_size, options.nice_len) = (dictionary, nice);
        let told = AtomicU64::new(0);
        let done = |n| {
            told.fetch_add(n, Relaxed);
        };
        let packed = pack(whole([data].into_iter(), data.len()), &options, cores, &team, &done).unwrap();
        assert_eq!(told.into_inner(), data.len() as u64);
        let mut back = Vec::new();
        lzma_rust2::Lzma2Reader::new(packed.as_slice(), dictionary, None).read_to_end(&mut back).unwrap();
        assert!(back == data, "{} bytes, dictionary {dictionary}, {cores} cores", data.len());
        packed.len()
    }

    #[test]
    fn every_size_comes_back() {
        let all = words(2 * PIECE + 3);
        for size in [0, 1, 2, 3, 4, 5, 300, PIECE - 1, PIECE, PIECE + 1, PIECE + 3, 2 * PIECE, 2 * PIECE + 1, all.len()]
        {
            there_and_back(&all[..size], 1 << 20, 32, 2);
        }
    }

    #[test]
    fn every_kind_comes_back() {
        let half = noise(PIECE / 2, 3);
        let kinds = [
            vec![0; 3 * PIECE + 77],
            noise(2 * PIECE + 9, 5),
            [&half[..], &vec![1; PIECE], &half, &words(PIECE), &half].concat(),
            b"abcabcabd".repeat(PIECE / 3),
        ];
        for data in &kinds {
            for nice in [32, 273] {
                there_and_back(data, 1 << 22, nice, 3);
            }
        }
    }

    /// The trees are a ring, and with a small dictionary it goes round many times.
    #[test]
    fn a_small_dictionary_goes_round() {
        let all = words(5 * PIECE);
        for dictionary in [1 << 16, 1 << 18] {
            there_and_back(&all, dictionary, 64, 2);
        }
    }

    #[test]
    fn what_repeats_far_back_is_found_across_pieces() {
        let far = noise(PIECE, 11);
        let data = [&far[..], &noise(2 * PIECE, 12), &far].concat();
        let size = there_and_back(&data, 1 << 22, 32, 4);
        assert!(size < 3 * PIECE + PIECE / 50, "{size}");
    }

    /// The same settings and one core, as the library does it alone.
    #[test]
    fn hardly_larger_than_from_one_core() {
        use std::io::Write;
        let data = words(4 * PIECE);
        let mut options = lzma_rust2::Lzma2Options::with_preset(5);
        options.lzma_options.dict_size = 1 << 22;
        let mut alone = lzma_rust2::Lzma2Writer::new(Vec::new(), options);
        alone.write_all(&data).unwrap();
        let alone = alone.finish().unwrap().len();
        let size = there_and_back(&data, 1 << 22, 32, 4);
        assert!(size < alone + alone / 100, "{size} instead of {alone}");
    }

    #[test]
    fn cancel_ends_it() {
        let control = Control::default();
        let team = Team::new(&control, u64::MAX);
        let data = words(2 * PIECE);
        let result = pack(whole([&data].into_iter(), data.len()), &LzmaOptions::with_preset(5), 2, &team, &|_| {
            control.cancel();
        });
        assert!(matches!(result, Err(crate::Error::Cancelled)));
    }

    #[test]
    fn a_small_pc_does_it_with_fewer() {
        let (size, dictionary) = (120 << 20, 32 << 20);
        assert_eq!(cores(size, dictionary, 32, u64::MAX), 16);
        assert_eq!(cores(size, dictionary, 6, u64::MAX), 6);
        assert_eq!(cores(2 << 20, dictionary, 32, u64::MAX), 0, "too little to do");
        assert_eq!(cores(size, dictionary, 32, 100 << 20), 0, "too little memory");
        let few = cores(size, dictionary, 32, 900 << 20);
        assert!((FEWEST..16).contains(&few), "{few}");
        assert!(need(size, dictionary, few) <= 900 << 20);
    }
}
