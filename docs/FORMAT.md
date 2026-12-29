# The .shoko format, version 1

What a `.shoko` archive looks like inside, so that it can still be opened if Shoko is ever gone. The code that reads it
is `crates/core/src/own.rs` and the folder `own` beside it. Where this page and the code differ, the code is right.

**The promise:** every later Shoko opens every archive an earlier one made. Three archives from the first day are in
`crates/core/tests/files/shoko`, and a test opens them before each release. Anything that changes what the bytes mean
gets a new version number, and the reader for the old one stays.

## Numbers

*Long* is 8 bytes, lowest first. *Num* is 7 bits per byte, lowest first, with the top bit set on all but the last
byte. *Sum* is the first 8 bytes of a SHA-256.

## The file

1. **The start**, 64 bytes: `93 'S' 'H' 'O' 'K' 'O' 0D 0A`, the version (1), flags (1: locked, 2: strong), two zero
   bytes, 16 bytes of salt, where the list is, its length packed, its length unpacked (three longs), the sum of the
   packed list (zero if locked), and the CRC-32 of those 60 bytes.
2. **Groups**, one after another. Each is a *head* packed with Zstandard and then its *blocks*.
3. **The list**, packed with Zstandard, at the end.

Split archives are this file cut into `.001`, `.002` and so on.

## The list

- Groups: how many (num), and for each: where it starts, how long its head is packed and unpacked (longs), how many
  contents it has (num).
- Contents: how many in all, the length of each (nums), then the sum of each. A content is a whole file up to 64 MB, or
  64 MB of a longer one.
- Entries: how many, and for each: 1 for a folder or 0 for a file, its name (length and UTF-8, `/` between folders), when
  it was changed (long, seconds since 1970), how many contents it has and which. Each content's number is written as the
  difference to the one before, starting at 0. Equal files name the same contents.

## A group

Its contents are *opened* first (see below) and stand one after another, 512 MB at most. The head has:

- For each content: its opened length, and its steps.
- Segments: how many, and for each a *kind* (3 bytes), its length, and the length of a row in a picture.
- Repeats: how many, and for each the distance from the end of the last repeat, how far back the same bytes are, and
  how many. These bytes are in no block.
- Blocks: how many, and for each a kind, a *way* (1 byte), its length and its packed length. A block holds what is left
  of all segments of its kind, in order. 32 MB at most.

Kinds: 0 text, 1 program, 2 textures (8 or 16 bytes each), 3 picture (1 to 4 bytes a dot), 4 rows of numbers
(2 to 96 bytes), 5 sound (sides, bytes a sample), 6 anything else, 7 packed already.

Programs have their jump targets turned into places first (`own/x86.rs`).

Ways: 0 as it is, 1 Zstandard, 2 sound (`own/sound.rs`), 3 the strong coder (`own/model.rs`), 4 PPMd (variant H),
5 LZMA. 6 to 9 are LZMA over columns: as they are, less the value before, less the row above, or as dots. 16 to 19 are the
same with PPMd inside.

The strong coder and the one for sound guess each bit from what came before. They only use whole numbers, and
logarithms of our own (`own/maths.rs`), so that every computer guesses the same.

## Steps: photos, PNG, zip and PDF

Files that are packed already are opened, and Shoko only does that after it closed them again and got the very same
bytes. The steps say how to put a content together from its opened bytes:

- 0: so many bytes as they are.
- 1: a JPEG, packed with Lepton (`lepton_jpeg` 0.5).
- 2: Deflate: what was in it (itself in steps, up to a fixed depth), and what `preflate-rs` 0.7.6 needs to pack it the
  same way again. That package is in `vendor`, so it stays what it is.
- 3: a PNG: the lengths of its pieces, rows, bytes in a row and in a dot, its dots, and the same for its Deflate.

## Locked archives

PBKDF2 with HMAC-SHA-256, 600,000 rounds, makes a main key from the password and the salt. HMAC-SHA-256 of `encrypt`
and `sign` under it are the two keys. The list, each head and each block are encrypted with AES-256 in counter mode, and
get 16 more bytes: the start of an HMAC-SHA-256 over their place, their length, what stays readable about them, and the
encrypted bytes. The place in the file is the upper half of the counter, so nothing is encrypted twice alike. Names,
sizes and contents are hidden. The size of the whole archive isn't.

## What a reader must not believe

Lengths and counts come from the file, so a reader checks each before it takes memory for it. Shoko's limits: a list
of 1 GB, a group of 512 MB, a block of 32 MB, a content of 64 MB. Every content is compared with its sum before a file
gets its name.
