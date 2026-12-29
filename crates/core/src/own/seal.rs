// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Protects an archive with a password: names, sizes and contents. AES-256 in counter mode, and a signature over
//! everything encrypted. Each piece has its place in the archive as its number, which no other has.

use crate::secret::Password;
use crate::{Error, Result};
use aes::Aes256;
use ctr::Ctr128BE;
use ctr::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use shoko_words::fill;

pub(crate) const SALT: usize = 16;
/// How much longer a piece gets.
pub(crate) const TAG: usize = 16;
/// Makes guessing slow. Part of the format.
const ROUNDS: u32 = 600_000;

pub(crate) fn new_salt() -> Result<[u8; SALT]> {
    let mut salt = [0; SALT];
    getrandom::fill(&mut salt).map_err(|e| Error::Unsupported(fill("no random numbers ({why})", &[("why", &e)])))?;
    Ok(salt)
}

pub(crate) struct Lock {
    cipher: [u8; 32],
    sign: Hmac<Sha256>,
}

impl Lock {
    pub fn new(password: &Password, salt: &[u8; SALT]) -> Result<Lock> {
        let mut main = [0; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(password.text().as_bytes(), salt, ROUNDS, &mut main);
        let key = |what: &[u8]| -> Result<[u8; 32]> {
            let mut mac = hmac(&main)?;
            mac.update(what);
            Ok(mac.finalize().into_bytes().into())
        };
        Ok(Lock { cipher: key(b"encrypt")?, sign: hmac(&key(b"sign")?)? })
    }

    fn stream(&self, at: u64, data: &mut [u8]) -> Result<()> {
        let start = u128::from(at) << 64;
        let mut cipher =
            Ctr128BE::<Aes256>::new_from_slices(&self.cipher, &start.to_be_bytes()).map_err(Error::corrupt)?;
        cipher.try_apply_keystream(data).map_err(Error::corrupt)
    }

    fn signature(&self, at: u64, with: &[u8], data: &[u8]) -> Hmac<Sha256> {
        let mut mac = self.sign.clone();
        mac.update(&at.to_be_bytes());
        mac.update(&(with.len() as u64).to_be_bytes());
        mac.update(with);
        mac.update(data);
        mac
    }

    /// `with` stays readable, but can't be changed either.
    pub fn lock(&self, at: u64, with: &[u8], data: &mut Vec<u8>) -> Result<()> {
        self.stream(at, data)?;
        let tag = self.signature(at, with, data).finalize().into_bytes();
        data.extend_from_slice(&tag[..TAG]);
        Ok(())
    }

    /// `None` if a single bit is not as it was, or the password is another.
    pub fn open(&self, at: u64, with: &[u8], mut data: Vec<u8>) -> Result<Option<Vec<u8>>> {
        let Some(len) = data.len().checked_sub(TAG) else { return Ok(None) };
        let tag = data.split_off(len);
        if self.signature(at, with, &data).verify_truncated_left(&tag).is_err() {
            return Ok(None);
        }
        self.stream(at, &mut data)?;
        Ok(Some(data))
    }
}

fn hmac(key: &[u8]) -> Result<Hmac<Sha256>> {
    <Hmac<Sha256> as KeyInit>::new_from_slice(key).map_err(Error::corrupt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_change_is_noticed() {
        let lock = |p| Lock::new(&Password::new(p).unwrap(), &[7; SALT]).unwrap();
        let (mine, other) = (lock("a"), lock("b"));
        let mut data = b"what is inside".to_vec();
        mine.lock(64, b"head", &mut data).unwrap();
        assert_eq!(mine.open(64, b"head", data.clone()).unwrap().unwrap(), b"what is inside");
        let refused = |l: &Lock, at, with: &[u8], d: &[u8]| l.open(at, with, d.to_vec()).unwrap().is_none();
        assert!(refused(&other, 64, b"head", &data) && refused(&mine, 65, b"head", &data));
        assert!(refused(&mine, 64, b"heae", &data) && refused(&mine, 64, b"head", &data[..9]));
        for i in 0..data.len() {
            let mut bad = data.clone();
            bad[i] ^= 1;
            assert!(refused(&mine, 64, b"head", &bad), "{i}");
        }
        // The same words in another place look different.
        let mut again = b"what is inside".to_vec();
        mine.lock(900, b"head", &mut again).unwrap();
        assert_ne!(again, data);
    }
}
