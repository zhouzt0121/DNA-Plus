//! Pure-Rust LZ4HC block encoder (hash chains + lazy matching).
//!
//! Output is a raw LZ4 block (no size prefix), decodable by
//! `lz4_flex::block::decompress` and by the EROFS decompressor.
//! Levels 1..=12 mirror the reference `lz4hc` presets in spirit:
//! higher levels search longer hash chains with larger hash tables.
//! The encoder never panics on incompressible data; such input simply
//! produces a literal-heavy block (callers may store it plain).

/// Compresses `input` as a raw LZ4 block at the given HC level
/// (clamped to 1..=12; 0 is treated as 9, the usual default).
pub fn compress(input: &[u8], level: i32) -> Vec<u8> {
    let level = if level == 0 { 9 } else { level.clamp(1, 12) };
    compress_inner(input, level)
}

/// Alias matching the naming used by some callers.
pub fn compress_hc(input: &[u8], level: i32) -> Vec<u8> {
    compress(input, level)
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
        9 => (16, 1024, 512),
        10 => (16, 2048, 512),
        11 => (17, 4096, 1024),
        _ => (17, 8192, 1024),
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

fn emit_sequence(
    out: &mut Vec<u8>,
    literals: &[u8],
    offset: usize,
    matchlen: usize,
) {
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

struct Tables {
    head: Vec<i32>,
    prev: Vec<i32>,
    hash_bits: u32,
    attempts: usize,
    good_len: usize,
}

impl Tables {
    fn insert(&mut self, input: &[u8], pos: usize) {
        let h = hash_pos(input, pos, self.hash_bits);
        self.prev[pos] = self.head[h];
        self.head[h] = pos as i32;
    }

    /// Longest match at `pos` among the hash chain (does not insert `pos`).
    fn find(
        &self,
        input: &[u8],
        pos: usize,
        matchlimit: usize,
    ) -> Option<(usize, usize)> {
        let h = hash_pos(input, pos, self.hash_bits);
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
            // Quick reject using the byte at the current best length.
            if best_len == 0
                || (pos + best_len < matchlimit && input[c + best_len] == input[pos + best_len])
            {
                let mut len = 0usize;
                while pos + len < matchlimit && input[c + len] == input[pos + len] {
                    len += 1;
                }
                if len >= 4 && len > best_len {
                    best_len = len;
                    best_off = off;
                    if len >= self.good_len {
                        break;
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
}

fn compress_inner(input: &[u8], level: i32) -> Vec<u8> {
    let len = input.len();
    if len == 0 {
        return vec![0u8];
    }
    if len < 13 {
        let mut out = Vec::with_capacity(len + 2);
        emit_literals_only(&mut out, input);
        return out;
    }

    let (mut hash_bits, attempts, good_len) = params(level);
    while hash_bits > 12 && (1usize << hash_bits) > len.saturating_mul(4).max(4096) {
        hash_bits -= 1;
    }
    let mut tables = Tables {
        head: vec![-1i32; 1usize << hash_bits],
        prev: vec![-1i32; len],
        hash_bits,
        attempts,
        good_len,
    };

    let matchlimit = len - 5; // matches never extend past this
    let search_limit = len - 12; // matches never start past this
    let mut out: Vec<u8> = Vec::with_capacity(len / 2 + 64);
    let mut anchor = 0usize;
    let mut pos = 0usize;

    while pos <= search_limit {
        let found = tables.find(input, pos, matchlimit);
        let (off, mlen) = match found {
            None => {
                tables.insert(input, pos);
                pos += 1;
                continue;
            }
            Some(v) => v,
        };

        // Lazy matching: one step ahead may give a longer match.
        if pos + 1 <= search_limit {
            tables.insert(input, pos);
            if let Some((_noff, nlen)) = tables.find(input, pos + 1, matchlimit) {
                if nlen > mlen {
                    pos += 1;
                    continue;
                }
            }
            // `pos` is already inserted; emit the match at `pos`.
        } else {
            tables.insert(input, pos);
        }

        emit_sequence(&mut out, &input[anchor..pos], off, mlen);
        let match_end = pos + mlen;
        // Insert positions inside the match (except the last one) so
        // later matches can reference them.
        let mut p = pos + 1;
        while p + 1 < match_end {
            if p + 4 <= len {
                tables.insert(input, p);
            }
            p += 1;
        }
        pos = match_end;
        anchor = pos;
    }

    emit_literals_only(&mut out, &input[anchor..]);
    out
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
        // Long target string S, preceded (between occurrences) by decoys
        // sharing S's first 4 bytes but differing at byte 4. A single-
        // candidate fast encoder latches onto the most recent decoy
        // (4-byte match) and misses the long match; HC walks the chain.
        let s: Vec<u8> = (0..200u32).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
        let mut v: Vec<u8> = Vec::new();
        v.extend_from_slice(&s); // origin occurrence
        for round in 0..200u32 {
            for d in 0..8u32 {
                v.extend_from_slice(&s[0..4]);
                v.push(0xffu8.wrapping_sub(d as u8)); // != s[4] (=48)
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
        rt(b"hello world", 1);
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
}
