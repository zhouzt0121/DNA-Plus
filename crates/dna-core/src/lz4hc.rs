//! Pure-Rust LZ4HC block encoder (hash chains + lazy matching).
//!
//! Output is a raw LZ4 block (no size prefix), decodable by
//! `lz4_flex::block::decompress` and by the EROFS decompressor.
//! Levels 1..=12 mirror the reference `lz4hc` presets in spirit:
//! higher levels search longer hash chains with larger hash tables.
//! The encoder never panics on incompressible data; such input simply
//! produces a literal-heavy block (callers may store it plain).
//!
//! Speed notes (mkerofs-speed):
//! * [`Encoder`] is reusable state: the hash table is allocated once
//!   and reset by recording touched slots (generation stamps), instead
//!   of allocating/zeroing a head table plus a `prev` array sized to
//!   the input on every call. `prev` entries are only ever read for
//!   positions inserted during the current run, so stale entries from
//!   previous runs are never observed.
//! * [`Encoder::compress_dest_size`] is a single-pass
//!   compress-to-destSize in the spirit of `LZ4_compress_HC_destSize`:
//!   it stops as soon as the next sequence (or the pending literals)
//!   would exceed the destination capacity, truncates the final
//!   literal run to fit, and returns the number of input bytes
//!   consumed. The produced bytes are always a valid LZ4 block for
//!   exactly those consumed bytes.
//! * Match extension compares 8 bytes at a time; long matches inside
//!   a match are inserted sparsely; lazy matching is skipped once a
//!   match is already long.
//! * [`compress`]/[`compress_dest_size_cached`] reuse one encoder per
//!   thread via thread-local storage.

use std::cell::RefCell;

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

fn params(level: i32) -> (u32, usize, usize) {
    // (hash_bits, max_chain_attempts, good_length)
    match level.clamp(1, 12) {
        1 => (14, 8, 32),
        2 => (14, 16, 32),
        3 => (14, 32, 64),
        4 => (15, 64, 64),
        5 => (15, 128, 128),
        6 => (15, 256, 128),
        7 => (16, 512, 256),
        8 => (16, 1024, 256),
        9 => (16, 512, 128),
        10 => (16, 1024, 256),
        11 => (17, 2048, 512),
        _ => (17, 4096, 512),
    }
}

#[inline]
fn read_u32(input: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes([
        input[pos],
        input[pos + 1],
        input[pos + 2],
        input[pos + 3],
    ])
}

#[inline]
fn hash_pos(input: &[u8], pos: usize, hash_bits: u32) -> usize {
    let v = read_u32(input, pos).wrapping_mul(2654435761);
    (v >> (32 - hash_bits)) as usize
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
/// equal and the match may not extend to `matchlimit`.
#[inline]
fn match_len(input: &[u8], cand: usize, pos: usize, matchlimit: usize) -> usize {
    let mut len = 4usize;
    while pos + len + 8 <= matchlimit {
        let a = u64::from_le_bytes(
            input[pos + len..pos + len + 8].try_into().unwrap(),
        );
        let b = u64::from_le_bytes(
            input[cand + len..cand + len + 8].try_into().unwrap(),
        );
        let diff = a ^ b;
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
    head: Vec<i32>,
    prev: Vec<i32>,
    head_stamp: Vec<u32>,
    touched: Vec<u32>,
    gen: u32,
    hash_bits: u32,
    attempts: usize,
    good_len: usize,
}

impl Encoder {
    pub fn new(level: i32) -> Self {
        let (hash_bits, attempts, good_len) = params(normalize_level(level));
        let n = 1usize << hash_bits;
        Encoder {
            head: vec![-1i32; n],
            prev: Vec::new(),
            head_stamp: vec![0u32; n],
            touched: Vec::new(),
            gen: 0,
            hash_bits,
            attempts,
            good_len,
        }
    }

    fn prepare(&mut self, input_len: usize) {
        if self.prev.len() < input_len {
            self.prev.resize(input_len, -1);
        }
        self.gen += 1;
        if self.gen == u32::MAX {
            self.head_stamp.iter_mut().for_each(|s| *s = 0);
            self.gen = 1;
        }
        self.touched.clear();
    }

    fn finish(&mut self) {
        for &h in &self.touched {
            self.head[h as usize] = -1;
        }
        self.touched.clear();
    }

    #[inline]
    fn insert(&mut self, input: &[u8], pos: usize) {
        let h = hash_pos(input, pos, self.hash_bits);
        if self.head_stamp[h] != self.gen {
            self.head_stamp[h] = self.gen;
            self.touched.push(h as u32);
        }
        self.prev[pos] = self.head[h];
        self.head[h] = pos as i32;
    }

    /// Longest match at `pos` among the hash chain (does not insert `pos`).
    fn find(&self, input: &[u8], pos: usize, matchlimit: usize) -> Option<(usize, usize)> {
        let h = hash_pos(input, pos, self.hash_bits);
        let seq = read_u32(input, pos);
        let mut cand = self.head[h];
        let mut best_len = 0usize;
        let mut best_off = 0usize;
        let mut tries = self.attempts;
        while cand >= 0 && tries > 0 {
            tries -= 1;
            let c = cand as usize;
            if c >= pos {
                break;
            }
            let off = pos - c;
            if off > 65535 {
                break;
            }
            if read_u32(input, c) == seq {
                let plausible = best_len == 0
                    || pos + best_len >= matchlimit
                    || input[c + best_len] == input[pos + best_len];
                if plausible {
                    let len = match_len(input, c, pos, matchlimit);
                    if len >= 4 && len > best_len {
                        best_len = len;
                        best_off = off;
                        if len >= self.good_len {
                            break;
                        }
                        // A decent match already in hand: do not burn
                        // the whole chain budget looking for better.
                        if len >= 32 && (self.attempts - tries) > 64 {
                            break;
                        }
                    }
                }
            }
            cand = self.prev[c];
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
            out.push(0);
            return 0;
        }
        if len < 13 {
            if lit_block_size(len) <= dst_cap {
                emit_literals_only(out, input);
                return len;
            }
            let l = max_fit_literals(dst_cap).min(len);
            emit_literals_only(out, &input[..l]);
            return l;
        }

        self.prepare(len);
        let matchlimit = len - 5;
        let search_limit = len - 12;
        let bounded = dst_cap != usize::MAX;
        let mut anchor = 0usize;
        let mut pos = 0usize;
        let mut steps_since_check = 0u32;

        while pos <= search_limit {
            let found = self.find(input, pos, matchlimit);
            let (off, mlen) = match found {
                None => {
                    self.insert(input, pos);
                    pos += 1;
                    if bounded {
                        steps_since_check += 1;
                        if steps_since_check >= 128 {
                            steps_since_check = 0;
                            let pending = pos - anchor;
                            if pending > 0
                                && out.len() + lit_block_size(pending) > dst_cap
                            {
                                let l = max_fit_literals(
                                    dst_cap.saturating_sub(out.len()),
                                )
                                .min(pending);
                                emit_literals_only(out, &input[anchor..anchor + l]);
                                let consumed = anchor + l;
                                self.finish();
                                return consumed;
                            }
                        }
                    }
                    continue;
                }
                Some(v) => v,
            };

            // Lazy matching: one step ahead may give a longer match.
            // Skipped once the current match is already long.
            if mlen < 256 && pos + 1 <= search_limit {
                self.insert(input, pos);
                if let Some((_noff, nlen)) = self.find(input, pos + 1, matchlimit) {
                    if nlen > mlen {
                        pos += 1;
                        continue;
                    }
                }
            } else {
                self.insert(input, pos);
            }

            let litlen = pos - anchor;
            if out.len() + seq_size(litlen, mlen) > dst_cap {
                let l = max_fit_literals(dst_cap.saturating_sub(out.len())).min(litlen);
                emit_literals_only(out, &input[anchor..anchor + l]);
                let consumed = anchor + l;
                self.finish();
                return consumed;
            }

            emit_sequence(out, &input[anchor..pos], off, mlen);
            let match_end = pos + mlen;
            // Insert positions inside the match so later matches can
            // reference them. For very long matches insert sparsely
            // (plus the tail position, which gives small offsets).
            if mlen > 1 {
                let step = if mlen > 1024 {
                    16
                } else if mlen > 128 {
                    4
                } else {
                    1
                };
                let mut p = pos + 1;
                while p + 1 < match_end {
                    if p + 4 <= len {
                        self.insert(input, p);
                    }
                    p += step;
                }
                if step > 1 && match_end >= 2 {
                    let p = match_end - 2;
                    if p > pos && p + 4 <= len {
                        self.insert(input, p);
                    }
                }
            }
            pos = match_end;
            anchor = pos;
        }

        let pending = len - anchor;
        if out.len() + lit_block_size(pending) <= dst_cap {
            emit_literals_only(out, &input[anchor..]);
            self.finish();
            len
        } else {
            let l = max_fit_literals(dst_cap.saturating_sub(out.len())).min(pending);
            emit_literals_only(out, &input[anchor..anchor + l]);
            let consumed = anchor + l;
            self.finish();
            consumed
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
