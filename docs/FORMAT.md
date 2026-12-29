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
   bytes (anything else is refused), 16 bytes of salt, where the list is, its length packed, its length unpacked (three longs), the sum of the
   packed list (zero if locked), and the CRC-32 of those 60 bytes.
2. **Groups**, one after another. Each is a *head* packed with Zstandard and then its *blocks*.
3. **The list**, packed with Zstandard, at the end.

Split archives are this file cut into `.001`, `.002` and so on.

## The list

- Groups: how many, and for each: where it starts, how long its head is packed and unpacked, how many contents it has.
  All of them are nums.
- Contents: how many in all, the length of each (nums), then the sum of each. A content is a whole file up to 64 MB, or
  64 MB of a longer one.
- Entries: how many, and for each: 1 for a folder or 0 for a file, its name (length and UTF-8, `/` between folders), when
  it was changed (num, seconds since 1970), how many contents it has and which. Each content's number is written as the
  difference to the one before, starting at 0. Equal files name the same contents.

## A group

Its contents are *opened* first (see below) and stand one after another, 512 MB at most. Closed again, they are 512 MB
at most as well. The blocks follow the head without a gap. All numbers in the head are nums:

- For each content: its opened length, and its steps.
- Segments: how many, and for each a *kind* (3 bytes), its length, and a *row*: how many bytes back the row above is, or
  for a program the address in memory where the segment goes.
- Repeats: how many, and for each the distance from the end of the last repeat, how far back the same bytes are, and
  how many. These bytes are in no block.
- Blocks: how many, and for each a kind, a *way* (1 byte), its length and its packed length. A block holds what is left
  of all segments of its kind, in order. 32 MB at most.

Kinds: 0 text, 1 program, 2 textures (8 or 16 bytes each), 3 picture (1 to 4 bytes a dot), 4 rows of numbers
(2 to 96 bytes), 5 sound (sides, bytes a sample), 6 anything else, 7 packed already.

What is left of a program has its jump targets turned into places (`own/x86.rs`). In rows of numbers whose length
divides by 4, the bytes of each 4-byte number are turned round, counted from the start of the segment; a number that is
cut by a repeat stays as it is. Repeats are filled in after both were taken back.

Ways: 0 as it is, 1 Zstandard, 2 sound (`own/sound.rs`), 3 the strong coder (`own/model.rs`), 4 PPMd (variant H),
5 LZMA. 6 to 9 are LZMA over columns: as they are, less the value before, less the row above, or as dots. 16 to 19 are the
same with PPMd inside.

- LZMA is an `.lzma` file with its 13 bytes at the front.
- PPMd has order 8 and 12 bytes of memory for each byte of the block, but 2 MB at least and 192 MB at most. The coder
  for its numbers is the one of 7-Zip, without an end mark.
- Sound: samples at the end that fill no whole step stand in front of what is packed, as they are.

The strong coder and the one for sound guess each bit from what came before. They only use whole numbers, and
logarithms of our own (`own/maths.rs`), so that every computer guesses the same.

## Steps: photos, PNG, zip and PDF

Files that are packed already are opened, and Shoko only does that after it closed them again and got the very same
bytes. The steps say how to put a content together from its opened bytes:

Each step is its number (1 byte) and then nums, in this order. *Fix* is what `preflate-rs` 0.7.6 needs to pack the same
way again. That package is in `vendor`, so it stays what it is.

- 0, as it is: the length.
- 1, a JPEG, packed with Lepton (`lepton_jpeg` 0.5): its length packed, its length as a file.
- 2, Deflate: the length of its text, of the fix, and packed again. Then how many steps the text itself has, and these
  steps, up to a fixed depth. The opened bytes are the text and then the fix.
- 3, the picture in a PNG: how many rows, the bytes in a row and in a dot, the length of the fix, how many `IDAT` pieces,
  and the length of each. The opened bytes are the CRC-32 of each piece, the first 2 and the last 4 bytes around the
  Deflate, the fix, how each row was written (1 byte each), and the dots. Everything else of the file is step 0.

## Locked archives

PBKDF2 with HMAC-SHA-256, 600,000 rounds, makes a main key from the password and the salt. HMAC-SHA-256 of `encrypt`
and `sign` under it are the two keys. The list, each head and each block are encrypted with AES-256 in counter mode, and
get 16 more bytes at their end: the start of an HMAC-SHA-256 over the place in the file and the length of what stays
readable about them (8 bytes each, *highest* first), what stays readable, and the encrypted bytes. For heads and blocks
nothing stays readable. For the list it is the version (1 byte), 1 or 0 for strong, and the list's length unpacked (long).

The packed length of the list counts those 16 bytes, the ones of heads and blocks don't. The place in the file is the
upper half of the counter (highest byte first), so nothing is encrypted twice alike.

Names, sizes and contents are hidden. The size of the whole archive isn't, nor how long the list is, which tells about
how many files there are.

## What a reader must not believe

Lengths and counts come from the file, so a reader checks each before it takes memory for it. A few thousand bytes can
say "nothing" a billion times, so it also adds up what all of it takes. Shoko's limits: a list
of 1 GB, a group of 512 MB, a block of 32 MB, a content of 64 MB, two million entries. Before
any work on a group, its steps have to give the lengths the list names. Every content is compared with its sum before a file
gets its name.
