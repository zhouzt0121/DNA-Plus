//! Pure-Rust LZ4HC block encoder (hash chains + lazy matching).
//!
//! Output is a raw LZ4 block (no size prefix), decodable by
//! `lz4_flex::block::decompress` and by the EROFS decompressor.
//! Levels 1..=12 mirror the reference `lz4hc` presets in spirit:
//! higher levels search longer hash chains with larger hash tables.
//! The encoder never panics on incompressible data; such input simply
//! produces a literal-heavy block (callers may store it plain).
//!
//! Performance notes (mkerofs-parallel):
//! * Hash chains live in a 64 KiB-window ring (`prev[pos & 0xffff]`) and a
//!   generation-tagged head table, so encoder state is allocated once per
//!   thread and never zeroed or resized between calls (no per-call table
//!   clearing, no `prev` array sized to the input).
//! * Each position is hashed once: the match search starts from the previous
//!   chain head and inserts the position in the same step. Lazy matching
//!   carries the match it found forward instead of re-searching the same
//!   position twice.
//! * Search depth is bounded per level (level 9 = 256 attempts, matching the
//!   reference `LZ4HC` preset) with an early exit once a match of `good_len`
//!   bytes is found.
//! * [`Encoder::compress_dest_size`] is a single-pass
//!   compress-to-destSize in the spirit of `LZ4_compress_HC_destSize`:
//!   it stops as soon as the next sequence (or the pending literals)
//!   would exceed the destination capacity, truncates the final
//!   literal run to fit, and returns the number of input bytes
//!   consumed. The produced bytes are always a valid LZ4 block for
//!   exactly those consumed bytes.
//! * [`compress`]/[`compress_dest_size_cached`] reuse one encoder per
//!   thread via thread-local storage.

use std::cell::RefCell;

/// Maximum LZ4 match offset, also the hash-chain ring size.
const WIN_SIZE: usize = 65536;
const WIN_MASK: usize = WIN_SIZE - 1;
const NONE: u32 = u32::MAX;
const LAST_LITERALS: usize = 5;
const MF_LIMIT: usize = 12;
const MAX_DISTANCE: usize = 65535;
/// Matches at least this long skip the one-step lazy evaluation.
const LAZY_MAX: usize = 128;

/// Compresses `input` as a raw LZ4 block at the given HC level
/// (clamped to 1..=12; 0 is treated as 9, the usual default).
pub fn compress(input: &[u8], level: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 2 + 64);
    compress_dest_size_cached(input, usize::MAX, level, &mut out);
    out
}

/// Alias matching the naming used by some callers.
pub fn compress_hc(input: &[u8], level: i32) -> Vec<u8> {
    compress(input, level)
}

/// Compress-to-destSize using a per-thread reusable encoder.
/// Returns the number of input bytes consumed; `out` (cleared first)
/// holds a valid raw LZ4 block decoding to `input[..consumed]` with
/// `out.len() <= dst_cap` (for `dst_cap == usize::MAX` this is a plain
/// full compression and `consumed == input.len()`).
pub fn compress_dest_size_cached(
    input: &[u8],
    dst_cap: usize,
    level: i32,
    out: &mut Vec<u8>,
) -> usize {
    let level = normalize_level(level);
    thread_local! {
        static ENC: RefCell<Option<(i32, Encoder)>> = const { RefCell::new(None) };
    }
    ENC.with(|cell| {
        let mut slot = cell.borrow_mut();
        let enc = match &mut *slot {
            Some((lvl, enc)) if *lvl == level => enc,
            slot => {
                *slot = Some((level, Encoder::new(level)));
                &mut slot.as_mut().unwrap().1
            }
        };
        enc.compress_dest_size(input, dst_cap, out)
    })
}

fn normalize_level(level: i32) -> i32 {
    if level == 0 {
        9
    } else {
        level.clamp(1, 12)
    }
}

/// `(hash_bits, max_chain_attempts, good_len)` per level.
fn params(level: i32) -> (u32, u32, u32) {
    match level.clamp(1, 12) {
        1 => (14, 4, 16),
        2 => (14, 8, 16),
        3 => (15, 16, 16),
        4 => (15, 32, 32),
        5 => (16, 64, 32),
        6 => (16, 128, 48),
        7 => (16, 256, 64),
        8 => (16, 256, 96),
        9 => (16, 256, 128),
        10 => (16, 512, 128),
        11 => (17, 1024, 256),
        _ => (17, 2048, 256),
    }
}

#[inline(always)]
fn read_u32(input: &[u8], pos: usize) -> u32 {
    let b = &input[pos..pos + 4];
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline(always)]
fn read_u64(input: &[u8], pos: usize) -> u64 {
    let b = &input[pos..pos + 8];
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn write_len_ext(out: &mut Vec<u8>, mut len: usize) {
    while len >= 255 {
        out.push(255);
        len -= 255;
    }
    out.push(len as u8);
}

#[inline]
fn ext_bytes(v: usize) -> usize {
    v / 255 + 1
}

#[inline]
fn lit_block_size(n: usize) -> usize {
    1 + if n >= 15 { ext_bytes(n - 15) } else { 0 } + n
}

#[inline]
fn seq_size(litlen: usize, matchlen: usize) -> usize {
    1 + if litlen >= 15 {
        ext_bytes(litlen - 15)
    } else {
        0
    } + litlen
        + 2
        + if matchlen >= 19 {
            ext_bytes(matchlen - 19)
        } else {
            0
        }
}

/// Largest literal-run length whose literal block fits in `cap_rem`.
#[inline]
fn max_fit_literals(cap_rem: usize) -> usize {
    if cap_rem == 0 {
        return 0;
    }
    let mut l = cap_rem - 1;
    for _ in 0..3 {
        let oh = 1 + if l >= 15 { ext_bytes(l - 15) } else { 0 };
        l = cap_rem.saturating_sub(oh);
    }
    l
}

fn emit_literals_only(out: &mut Vec<u8>, literals: &[u8]) {
    let litlen = literals.len();
    if litlen < 15 {
        out.push((litlen as u8) << 4);
    } else {
        out.push(0xf0);
        write_len_ext(out, litlen - 15);
    }
    out.extend_from_slice(literals);
}

fn emit_sequence(out: &mut Vec<u8>, literals: &[u8], offset: usize, matchlen: usize) {
    let litlen = literals.len();
    let mcode = matchlen - 4;
    let token_lit = litlen.min(15);
    let token_match = mcode.min(15);
    out.push(((token_lit as u8) << 4) | token_match as u8);
    if litlen >= 15 {
        write_len_ext(out, litlen - 15);
    }
    out.extend_from_slice(literals);
    out.extend_from_slice(&(offset as u16).to_le_bytes());
    if mcode >= 15 {
        write_len_ext(out, mcode - 15);
    }
}

/// Longest match length at `pos`/`cand`, given the first 4 bytes are
/// equal and the match may not extend past `matchlimit`.
#[inline]
fn match_len(input: &[u8], cand: usize, pos: usize, matchlimit: usize) -> usize {
    let mut len = 4usize;
    while pos + len + 8 <= matchlimit {
        let diff = read_u64(input, pos + len) ^ read_u64(input, cand + len);
        if diff != 0 {
            return len + (diff.trailing_zeros() / 8) as usize;
        }
        len += 8;
    }
    while pos + len < matchlimit && input[cand + len] == input[pos + len] {
        len += 1;
    }
    len
}

/// Reusable LZ4HC encoder state. One instance should be kept per
/// thread and reused across calls (see [`compress_dest_size_cached`]).
pub struct Encoder {
    /// `(generation << 32) | position`; a slot belongs to the current
    /// run iff its generation tag matches `gen`.
    head: Vec<u64>,
    /// Hash-chain links for the 64 KiB window, indexed by `pos & 0xffff`.
    /// Valid only for positions inserted during the current run (chains
    /// start at `head`, which only holds current-run positions).
    prev: Vec<u32>,
    gen: u32,
    hash_bits: u32,
    attempts: u32,
    good_len: u32,
}

impl Encoder {
    pub fn new(level: i32) -> Self {
        let (hash_bits, attempts, good_len) = params(normalize_level(level));
        let n = 1usize << hash_bits;
        Encoder {
            head: vec![0u64; n],
            prev: vec![NONE; WIN_SIZE],
            gen: 0,
            hash_bits,
            attempts,
            good_len,
        }
    }

    #[inline]
    fn prepare(&mut self) {
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            self.head.fill(0);
            self.gen = 1;
        }
    }

    #[inline(always)]
    fn hash(&self, input: &[u8], pos: usize) -> usize {
        let v = read_u32(input, pos).wrapping_mul(2654435761);
        (v >> (32 - self.hash_bits)) as usize
    }

    /// Inserts `pos` into the chain for hash slot `h` and returns the
    /// previous chain head (`NONE` if the slot is empty this run).
    #[inline(always)]
    fn insert(&mut self, input: &[u8], pos: usize, h: usize) -> u32 {
        let _ = input;
        let gen = self.gen;
        let old = self.head[h];
        let prev_pos = if (old >> 32) as u32 == gen {
            old as u32
        } else {
            NONE
        };
        self.head[h] = ((gen as u64) << 32) | (pos as u64);
        self.prev[pos & WIN_MASK] = prev_pos;
        prev_pos
    }

    /// Longest match at `pos` among the chain starting at `cand`
    /// (does not insert `pos`).
    #[inline]
    fn find(
        &self,
        input: &[u8],
        pos: usize,
        mut cand: u32,
        matchlimit: usize,
    ) -> Option<(u32, u32)> {
        let seq = read_u32(input, pos);
        let mut best_len = 3u32;
        let mut best_off = 0u32;
        let mut tries = self.attempts;
        let good = self.good_len;
        let total = self.attempts;
        while cand != NONE && tries > 0 {
            tries -= 1;
            let c = cand as usize;
            if c >= pos {
                break;
            }
            let off = pos - c;
            if off > MAX_DISTANCE {
                break;
            }
            if read_u32(input, c) == seq {
                let bl = best_len as usize;
                if bl < 4 || input[c + bl] == input[pos + bl] {
                    let len = match_len(input, c, pos, matchlimit) as u32;
                    if len > best_len {
                        best_len = len;
                        best_off = off as u32;
                        if len >= good {
                            break;
                        }
                        // A decent match already in hand: do not burn
                        // the whole chain budget looking for better.
                        if len >= 32 && total - tries > 64 {
                            break;
                        }
                    }
                }
            }
            cand = self.prev[c & WIN_MASK];
        }
        if best_len >= 4 {
            Some((best_off, best_len))
        } else {
            None
        }
    }

    /// Full compression into `out` (cleared first).
    pub fn compress_into(&mut self, input: &[u8], out: &mut Vec<u8>) {
        self.compress_dest_size(input, usize::MAX, out);
    }

    pub fn compress(&mut self, input: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len() / 2 + 64);
        self.compress_dest_size(input, usize::MAX, &mut out);
        out
    }

    /// Emits as many literals of `input[anchor..]` as fit in `cap` and
    /// returns the new consumed position. Returns `anchor` unchanged
    /// (and emits nothing) when the output is already at `cap`.
    #[inline]
    fn flush_literals(
        &self,
        out: &mut Vec<u8>,
        input: &[u8],
        anchor: usize,
        cap: usize,
    ) -> usize {
        let rem = cap.saturating_sub(out.len());
        if rem == 0 {
            return anchor;
        }
        let l = max_fit_literals(rem).min(input.len() - anchor);
        emit_literals_only(out, &input[anchor..anchor + l]);
        anchor + l
    }

    /// Single-pass compress-to-destSize. Returns bytes consumed;
    /// `out` becomes a valid LZ4 block for `input[..consumed]`.
    pub fn compress_dest_size(
        &mut self,
        input: &[u8],
        dst_cap: usize,
        out: &mut Vec<u8>,
    ) -> usize {
        out.clear();
        let len = input.len();
        if len == 0 {
            if dst_cap >= 1 {
                out.push(0);
            }
            return 0;
        }
        if len < MF_LIMIT + 1 {
            if lit_block_size(len) <= dst_cap {
                emit_literals_only(out, input);
                return len;
            }
            return self.flush_literals(out, input, 0, dst_cap);
        }

        self.prepare();
        let matchlimit = len - LAST_LITERALS;
        let search_limit = len - MF_LIMIT;
        let bounded = dst_cap != usize::MAX;
        let mut anchor = 0usize;
        let mut pos = 0usize;
        // Positions below `next_free` are already inserted into the chain.
        let mut next_free = 0usize;
        // Match already found (and `pos` already inserted) for `pos`.
        let mut pending: Option<(u32, u32)> = None;
        let mut steps = 0u32;

        while pos <= search_limit {
            let (off, mlen) = match pending.take() {
                Some(v) => v,
                None => {
                    let h = self.hash(input, pos);
                    let cand = self.insert(input, pos, h);
                    next_free = pos + 1;
                    match self.find(input, pos, cand, matchlimit) {
                        Some(v) => v,
                        None => {
                            pos += 1;
                            if bounded {
                                steps += 1;
                                if steps >= 128 {
                                    steps = 0;
                                    let lits = pos - anchor;
                                    if lits > 0
                                        && out.len() + lit_block_size(lits) > dst_cap
                                    {
                                        return self.flush_literals(
                                            out, input, anchor, dst_cap,
                                        );
                                    }
                                }
                            }
                            continue;
                        }
                    }
                }
            };

            // Lazy matching: one step ahead may give a longer match.
            // Skipped once the current match is already long.
            let mlen_us = mlen as usize;
            if mlen_us < LAZY_MAX && pos + 1 <= search_limit {
                let p1 = pos + 1;
                let h1 = self.hash(input, p1);
                let cand1 = self.insert(input, p1, h1);
                next_free = p1 + 1;
                if let Some((noff, nlen)) = self.find(input, p1, cand1, matchlimit) {
                    if nlen > mlen {
                        pos = p1;
                        pending = Some((noff, nlen));
                        continue;
                    }
                }
            }

            let litlen = pos - anchor;
            if out.len() + seq_size(litlen, mlen_us) > dst_cap {
                return self.flush_literals(out, input, anchor, dst_cap);
            }
            emit_sequence(out, &input[anchor..pos], off as usize, mlen_us);
            let match_end = pos + mlen_us;

            // Insert positions inside the match so later matches can
            // reference them. For very long matches insert densely near
            // the head, sparsely in the middle and densely at the tail
            // (which gives small offsets for the following sequences).
            let mut p = next_free;
            if match_end - p > 256 {
                let dense_end = (p + 64).min(match_end);
                while p < dense_end {
                    let h = self.hash(input, p);
                    self.insert(input, p, h);
                    p += 1;
                }
                while p + 8 <= match_end {
                    let h = self.hash(input, p);
                    self.insert(input, p, h);
                    p += 8;
                }
                let tail = match_end - 8;
                if tail > p {
                    p = tail;
                }
                while p < match_end {
                    let h = self.hash(input, p);
                    self.insert(input, p, h);
                    p += 1;
                }
            } else {
                while p < match_end {
                    let h = self.hash(input, p);
                    self.insert(input, p, h);
                    p += 1;
                }
            }
            next_free = match_end;
            pos = match_end;
            anchor = pos;
        }

        let lits = len - anchor;
        if out.len() + lit_block_size(lits) <= dst_cap {
            emit_literals_only(out, &input[anchor..]);
            len
        } else {
            self.flush_literals(out, input, anchor, dst_cap)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(data: &[u8], level: i32) {
        let enc = compress(data, level);
        let dec = lz4_flex::block::decompress(&enc, data.len()).unwrap();
        assert_eq!(dec.as_slice(), data, "level {level} len {}", data.len());
    }

    fn xorshift(state: &mut u64) -> u64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        x
    }

    fn random_bytes(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed | 1;
        let mut v = Vec::with_capacity(n);
        while v.len() < n {
            v.extend_from_slice(&xorshift(&mut s).to_le_bytes());
        }
        v.truncate(n);
        v
    }

    fn adversarial_data() -> Vec<u8> {
        let s: Vec<u8> = (0..200u32).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
        let mut v: Vec<u8> = Vec::new();
        v.extend_from_slice(&s);
        for round in 0..200u32 {
            for d in 0..8u32 {
                v.extend_from_slice(&s[0..4]);
                v.push(0xffu8.wrapping_sub(d as u8));
                let st = 0x9e37_79b9_7f4a_7c15u64 ^ ((round * 8 + d) as u64).wrapping_mul(0x2545_f491);
                let filler = random_bytes(20, st ^ 0x1234);
                v.extend_from_slice(&filler);
            }
            v.extend_from_slice(&s);
            v.extend_from_slice(&round.to_le_bytes());
            v.extend_from_slice(&[0xabu8; 12]);
        }
        v
    }

    #[test]
    fn roundtrip_various() {
        rt(b"", 9);
        rt(b"a", 9);
        rt(b"hello world", 9);
        rt(b"hello world hello world hello world", 12);
        let rep = vec![b'x'; 100_000];
        for lvl in [1, 3, 6, 9, 12] {
            rt(&rep, lvl);
        }
        let rnd = random_bytes(70_000, 0xdead_beef);
        for lvl in [1, 9, 12] {
            rt(&rnd, lvl);
        }
        let text: Vec<u8> = (0..200_000u32)
            .map(|i| ((i * 7 + i / 251) & 0xff) as u8)
            .collect();
        for lvl in [1, 5, 9, 12] {
            rt(&text, lvl);
        }
        rt(&adversarial_data(), 9);
    }

    #[test]
    fn hc_smaller_than_fast_on_compressible() {
        let data = adversarial_data();
        let fast = lz4_flex::block::compress(&data);
        let hc = compress(&data, 9);
        assert!(
            hc.len() < fast.len(),
            "HC ({}) must be smaller than fast LZ4 ({})",
            hc.len(),
            fast.len()
        );
        let dec = lz4_flex::block::decompress(&hc, data.len()).unwrap();
        assert_eq!(dec, data);
    }

    #[test]
    fn incompressible_never_panics() {
        let data = random_bytes(128 * 1024, 42);
        let enc = compress(&data, 12);
        let dec = lz4_flex::block::decompress(&enc, data.len()).unwrap();
        assert_eq!(dec, data);
    }

    #[test]
    fn dest_size_respects_cap_and_roundtrips() {
        let mut data = adversarial_data();
        data.extend_from_slice(&random_bytes(300_000, 0xbeef));
        data.extend_from_slice(&vec![0u8; 50_000]);
        let mut enc = Encoder::new(9);
        let mut out: Vec<u8> = Vec::new();
        for cap in [4096usize, 16_384, 65_536, 1 << 20] {
            let consumed = enc.compress_dest_size(&data, cap, &mut out);
            assert!(out.len() <= cap, "cap {cap}: out {} > cap", out.len());
            assert!(consumed <= data.len());
            let dec = lz4_flex::block::decompress(&out, consumed).unwrap();
            assert_eq!(dec.as_slice(), &data[..consumed], "cap {cap}");
        }
        // Unbounded destSize == full compression.
        let consumed = enc.compress_dest_size(&data, usize::MAX, &mut out);
        assert_eq!(consumed, data.len());
        // Reused encoder gives byte-identical output to a fresh one
        // (stale head/prev state must not leak between calls), even
        // after a truncated destSize call and a different-length input.
        let first = out.clone();
        let _ = enc.compress_dest_size(&data[..1000], 4096, &mut out);
        let _ = enc.compress_dest_size(&random_bytes(5000, 7), usize::MAX, &mut out);
        let consumed = enc.compress_dest_size(&data, usize::MAX, &mut out);
        assert_eq!(consumed, data.len());
        assert_eq!(out, first);
        let fresh = Encoder::new(9).compress(&data);
        assert_eq!(out, fresh);
    }

    #[test]
    fn dest_size_small_inputs() {
        let mut enc = Encoder::new(9);
        let mut out = Vec::new();
        for data in [&b""[..], b"a", b"hello world", b"0123456789ab"] {
            let consumed = enc.compress_dest_size(data, 4096, &mut out);
            assert_eq!(consumed, data.len());
            let dec = lz4_flex::block::decompress(&out, consumed).unwrap();
            assert_eq!(dec.as_slice(), data);
        }
        // Tiny cap truncates literals but stays valid.
        let data = random_bytes(100_000, 99);
        let consumed = enc.compress_dest_size(&data, 4096, &mut out);
        assert!(out.len() <= 4096);
        assert!(consumed < data.len());
        let dec = lz4_flex::block::decompress(&out, consumed).unwrap();
        assert_eq!(dec.as_slice(), &data[..consumed]);
    }
}
