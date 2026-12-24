// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Passwords, and the AES encryption WinZip added to ZIP. 7z encryption is done by its library.

use crate::{Error, Result};
use aes::{Aes128, Aes192, Aes256};
use ctr::Ctr128LE;
use ctr::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use shoko_words::{fill, tr};
use std::io::{self, Read};

/// Never shows up in debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    /// `None` for an empty text, which is the same as no password.
    pub fn new(text: &str) -> Option<Password> {
        (!text.is_empty()).then(|| Password(text.to_owned()))
    }

    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    /// ZIP never settled on how to store letters outside ASCII, so old Japanese passwords may be
    /// Shift-JIS.
    pub(crate) fn spellings(&self) -> Vec<Vec<u8>> {
        let mut all = vec![self.0.as_bytes().to_vec()];
        let (sjis, _, lossy) = encoding_rs::SHIFT_JIS.encode(&self.0);
        if !lossy && !self.0.is_ascii() {
            all.push(sjis.into_owned());
        }
        all
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Password(hidden)")
    }
}

/// What a ZIP entry says about its AES encryption.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AesInfo {
    /// 16, 24 or 32 bytes.
    key: usize,
    /// The first version also stores a checksum of the contents.
    pub has_crc: bool,
    /// The real compression method.
    pub method: u16,
}

/// What new archives say: version 2, AES-256, deflate.
pub(crate) const AES_FIELD: [u8; 7] = [2, 0, b'A', b'E', 3, 8, 0];
const TAG: u64 = 10;

impl AesInfo {
    pub fn parse(field: &[u8]) -> Option<AesInfo> {
        let &[version, 0, b'A', b'E', strength, m0, m1] = field.first_chunk::<7>()? else { return None };
        let key = match strength {
            1 => 16,
            2 => 24,
            3 => 32,
            _ => return None,
        };
        matches!(version, 1 | 2).then(|| AesInfo { key, has_crc: version == 1, method: u16::from_le_bytes([m0, m1]) })
    }
}

struct Keys {
    cipher: Box<dyn StreamCipher + Send>,
    mac: Hmac<Sha1>,
    check: [u8; 2],
}

fn derive(password: &[u8], salt: &[u8], key: usize) -> Result<Keys> {
    let mut out = [0; 66];
    let out = &mut out[..key * 2 + 2];
    pbkdf2::pbkdf2_hmac::<Sha1>(password, salt, 1000, out);
    let (encrypt, rest) = out.split_at(key);
    let (sign, check) = rest.split_at(key);
    // The counter starts at 1 for every entry, which is safe because every entry has its own key.
    let start = 1u128.to_le_bytes();
    let cipher: std::result::Result<Box<dyn StreamCipher + Send>, _> = match key {
        16 => Ctr128LE::<Aes128>::new_from_slices(encrypt, &start).map(|c| Box::new(c) as _),
        24 => Ctr128LE::<Aes192>::new_from_slices(encrypt, &start).map(|c| Box::new(c) as _),
        _ => Ctr128LE::<Aes256>::new_from_slices(encrypt, &start).map(|c| Box::new(c) as _),
    };
    let mac = <Hmac<Sha1> as KeyInit>::new_from_slice(sign).map_err(Error::corrupt)?;
    Ok(Keys { cipher: cipher.map_err(Error::corrupt)?, mac, check: [check[0], check[1]] })
}

/// Decrypts one ZIP entry.
pub(crate) struct AesReader<R> {
    from: R,
    /// Encrypted bytes still to come, without the signature at the end.
    left: u64,
    keys: Keys,
}

impl<R: Read> AesReader<R> {
    pub fn new(mut from: R, packed: u64, info: AesInfo, password: &Password) -> Result<Self> {
        let mut head = [0; 18];
        let salt = info.key / 2;
        let head = &mut head[..salt + 2];
        let left = packed.checked_sub(head.len() as u64 + TAG).ok_or_else(|| Error::corrupt(tr("too short")))?;
        from.read_exact(head).map_err(Error::corrupt)?;
        for spelling in password.spellings() {
            let keys = derive(&spelling, &head[..salt], info.key)?;
            if keys.check == head[salt..] {
                return Ok(AesReader { from, left, keys });
            }
        }
        Err(Error::Password { wrong: true })
    }

    /// Reads to the end and checks the signature, which covers every encrypted byte.
    pub fn verify(mut self) -> Result<()> {
        let mut buf = [0; 4096];
        while self.read(&mut buf).map_err(Error::corrupt)? > 0 {}
        let mut tag = [0; TAG as usize];
        self.from.read_exact(&mut tag).map_err(Error::corrupt)?;
        let bad = |_| Error::Corrupt(tr("the encrypted data was changed or damaged").into());
        self.keys.mac.verify_truncated_left(&tag).map_err(bad)
    }
}

impl<R: Read> Read for AesReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = (buf.len() as u64).min(self.left) as usize;
        if want == 0 {
            return Ok(0);
        }
        let n = self.from.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        self.keys.mac.update(&buf[..n]);
        self.keys.cipher.try_apply_keystream(&mut buf[..n]).map_err(io::Error::other)?;
        Ok(n)
    }
}

/// Encrypts one new ZIP entry.
pub(crate) struct Seal {
    keys: Keys,
    /// Goes in front of the data.
    pub head: Vec<u8>,
}

impl Seal {
    pub fn new(password: &Password) -> Result<Seal> {
        let mut head = vec![0; 16];
        getrandom::fill(&mut head)
            .map_err(|e| Error::Unsupported(fill("no random numbers ({why})", &[("why", &e)])))?;
        let keys = derive(password.text().as_bytes(), &head, 32)?;
        head.extend(keys.check);
        Ok(Seal { keys, head })
    }

    pub fn encrypt(&mut self, data: &mut [u8]) -> Result<()> {
        self.keys.cipher.try_apply_keystream(data).map_err(Error::corrupt)?;
        self.keys.mac.update(data);
        Ok(())
    }

    /// Goes after the data.
    pub fn tag(self) -> Vec<u8> {
        self.keys.mac.finalize().into_bytes()[..TAG as usize].to_vec()
    }
}
