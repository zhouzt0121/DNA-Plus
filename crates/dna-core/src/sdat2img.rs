use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{DnaError, Result};

pub const BLOCK_SIZE: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferList {
    pub version: u32,
    pub total_blocks: u64,
    pub new_ranges: Vec<(u64, u64)>,
    pub erase_ranges: Vec<(u64, u64)>,
    pub zero_ranges: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sdat2ImgStats {
    pub version: u32,
    pub blocks_written: u64,
    pub output_size: u64,
}

fn parse_rangeset(s: &str) -> Result<Vec<(u64, u64)>> {
    let mut nums: Vec<u64> = Vec::new();
    for tok in s.split(',') {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        let v: u64 = tok
            .parse()
            .map_err(|_| DnaError::format(format!("Invalid range in transfer.list: {}", s)))?;
        nums.push(v);
    }
    let mut ranges = Vec::new();
    if nums.len() < 3 {
        return Ok(ranges);
    }
    let mut i = 1usize;
    while i + 1 < nums.len() {
        let begin = nums[i];
        let end = nums[i + 1];
        if end < begin {
            return Err(DnaError::format(format!(
                "Invalid range in transfer.list: {},{}",
                begin, end
            )));
        }
        ranges.push((begin, end));
        i += 2;
    }
    Ok(ranges)
}

pub fn parse_transfer_list(text: &str) -> Result<TransferList> {
    let mut lines = text.lines();

    let first = match lines.next() {
        Some(l) => l.trim(),
        None => return Err(DnaError::format("transfer.list is empty")),
    };
    if first.is_empty() && text.trim().is_empty() {
        return Err(DnaError::format("transfer.list is empty"));
    }
    let version: u32 = first
        .parse()
        .map_err(|_| DnaError::format("Invalid transfer.list version"))?;
    if !(1..=4).contains(&version) {
        return Err(DnaError::unsupported(format!(
            "Unsupported transfer.list version: {}",
            version
        )));
    }

    let second = match lines.next() {
        Some(l) => l,
        None => return Err(DnaError::format("transfer.list is truncated")),
    };
    let total_blocks: u64 = second.trim().parse().unwrap_or(0);

    if version >= 2 {
        // stash entries needed simultaneously
        let _ = lines.next();
        // max blocks stashed simultaneously
        let _ = lines.next();
    }

    let mut tl = TransferList {
        version,
        total_blocks,
        new_ranges: Vec::new(),
        erase_ranges: Vec::new(),
        zero_ranges: Vec::new(),
    };

    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let cmd = match parts.next() {
            Some(c) => c,
            None => continue,
        };
        match cmd {
            "new" | "erase" | "zero" => {
                let range_str = match parts.next() {
                    Some(r) => r,
                    None => continue,
                };
                let ranges = parse_rangeset(range_str)?;
                match cmd {
                    "new" => tl.new_ranges.extend(ranges),
                    "erase" => tl.erase_ranges.extend(ranges),
                    _ => tl.zero_ranges.extend(ranges),
                }
            }
            // "move", "bsdiff", "imgdiff", "stash", "free", etc. carry no
            // new.dat payload for sdat2img purposes and are ignored,
            // exactly as in the reference implementation.
            _ => continue,
        }
    }

    Ok(tl)
}

pub fn default_output(new_dat: &Path) -> PathBuf {
    let mut out = new_dat.to_string_lossy().into_owned();
    if out.ends_with(".br") {
        out.truncate(out.len() - 3);
    }
    let nd = ".new.dat";
    if let Some(pos) = out.rfind(nd) {
        out.replace_range(pos..pos + nd.len(), ".img");
    } else if out.ends_with(".new") {
        let new_len = out.len() - ".new".len();
        out.truncate(new_len);
        out.push_str(".img");
    } else {
        out.push_str(".img");
    }
    PathBuf::from(out)
}

/// Segmented input: main file is segment 0, followed by `<input>.1` ..
/// `<input>.99`, stopping at the first missing number. For a `.br` input
/// the parts are therefore `<input>.br.1`, `<input>.br.2`, ... exactly as
/// in the reference implementation.
pub fn segmented_parts(input: &Path) -> Vec<PathBuf> {
    let mut parts: Vec<PathBuf> = Vec::new();
    if input.exists() {
        parts.push(input.to_path_buf());
    }
    for n in 1..=99u32 {
        let part = PathBuf::from(format!("{}.{}", input.display(), n));
        if !part.exists() {
            break;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        parts.push(input.to_path_buf());
    }
    parts
}

struct SegmentedReader {
    parts: Vec<PathBuf>,
    index: usize,
    cur: Option<File>,
}

impl SegmentedReader {
    fn new(input: &Path) -> Self {
        SegmentedReader {
            parts: segmented_parts(input),
            index: 0,
            cur: None,
        }
    }
}

impl Read for SegmentedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut total = 0usize;
        while total < buf.len() {
            if self.cur.is_none() {
                if self.index >= self.parts.len() {
                    break;
                }
                match File::open(&self.parts[self.index]) {
                    Ok(f) => self.cur = Some(f),
                    Err(_) => break,
                }
            }
            let cur = self.cur.as_mut().unwrap();
            match cur.read(&mut buf[total..]) {
                Ok(0) => {
                    self.cur = None;
                    self.index += 1;
                }
                Ok(got) => {
                    total += got;
                    if got < buf.len() - total {
                        // May be EOF on this part; loop will try next read,
                        // which returns 0 and advances. Avoid spinning when
                        // the underlying read returned a short count at EOF
                        // by peeking: if we got less than requested, check
                        // EOF on next iteration.
                    }
                    if total >= buf.len() {
                        break;
                    }
                    // If the file returned fewer bytes than requested it is
                    // at EOF (regular files); advance on next loop turn via
                    // a zero read. Continue looping.
                    // To prevent an infinite loop on short reads that are
                    // not EOF, the loop above handles it: next read will
                    // either return more data or 0.
                    // However regular File reads only short-read at EOF.
                    // Mark part exhausted if the read was short relative to
                    // the remaining request *and* we suspect EOF: we let
                    // the next read decide by continuing; but to match the
                    // reference exactly we advance when got < want and the
                    // next read would be 0. Simplest correct approach:
                    // continue loop; next read returns 0 -> advance.
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(total)
    }
}

fn has_br_extension(path: &Path) -> bool {
    path.to_string_lossy().ends_with(".br")
}

pub fn sdat2img(transfer_list: &Path, new_dat: &Path, out: &Path) -> Result<()> {
    sdat2img_with_stats(transfer_list, new_dat, out)?;
    Ok(())
}

pub fn sdat2img_with_stats(
    transfer_list: &Path,
    new_dat: &Path,
    out: &Path,
) -> Result<Sdat2ImgStats> {
    let text = std::fs::read_to_string(transfer_list).map_err(|_| {
        DnaError::format(format!(
            "Cannot open transfer.list: {}",
            transfer_list.display()
        ))
    })?;
    let tl = parse_transfer_list(&text)?;

    if tl.new_ranges.is_empty() {
        return Err(DnaError::format(
            "transfer list contains no 'new' ranges",
        ));
    }

    let mut max_end: u64 = tl.total_blocks;
    for &(_, end) in tl
        .new_ranges
        .iter()
        .chain(tl.erase_ranges.iter())
        .chain(tl.zero_ranges.iter())
    {
        if end > max_end {
            max_end = end;
        }
    }
    let output_size = max_end
        .checked_mul(BLOCK_SIZE)
        .ok_or_else(|| DnaError::format("output image size overflow"))?;

    let mut outfile = File::create(out)?;
    outfile.set_len(output_size)?;

    let is_br = has_br_extension(new_dat);
    let segmented = SegmentedReader::new(new_dat);

    let mut reader: Box<dyn Read> = if is_br {
        Box::new(brotli::Decompressor::new(segmented, 1 << 20))
    } else {
        Box::new(segmented)
    };

    let mut blocks_written: u64 = 0;
    let mut buf = vec![0u8; BLOCK_SIZE as usize];

    for &(start, end) in &tl.new_ranges {
        let mut blk = start;
        while blk < end {
            reader.read_exact(&mut buf).map_err(|_| {
                if is_br {
                    DnaError::format("truncated brotli stream")
                } else {
                    DnaError::format("unexpected end of input .new.dat file")
                }
            })?;
            outfile.seek(SeekFrom::Start(blk * BLOCK_SIZE))?;
            outfile.write_all(&buf).map_err(|_| {
                DnaError::format("failed to write output image")
            })?;
            blk += 1;
            blocks_written += 1;
        }
    }

    outfile.flush()?;
    Ok(Sdat2ImgStats {
        version: tl.version,
        blocks_written,
        output_size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_data() -> Vec<u8> {
        // 4 blocks of distinct data.
        let mut data = Vec::new();
        for b in 0..4u8 {
            data.extend(std::iter::repeat(b.wrapping_mul(37).wrapping_add(1)).take(4096));
        }
        data
    }

    fn write_v4(dir: &Path) -> PathBuf {
        let tl = dir.join("transfer.list");
        std::fs::write(
            &tl,
            "4\n10\n0\n0\nnew 4,0,2,5,7\nerase 2,3,4\nzero 2,8,9\n",
        )
        .unwrap();
        tl
    }

    #[test]
    fn parse_v1() {
        let tl = parse_transfer_list("1\n3\nnew 2,0,3\n").unwrap();
        assert_eq!(tl.version, 1);
        assert_eq!(tl.total_blocks, 3);
        assert_eq!(tl.new_ranges, vec![(0, 3)]);
        assert!(tl.erase_ranges.is_empty());
    }

    #[test]
    fn parse_v4_with_ignored_commands() {
        let tl = parse_transfer_list(
            "4\n10\n0\n0\nmove 1,0,1\nnew 4,0,2,5,7\nerase 2,3,4\nzero 2,8,9\nstash 1,0\nfree 0\n",
        )
        .unwrap();
        assert_eq!(tl.version, 4);
        assert_eq!(tl.new_ranges, vec![(0, 2), (5, 7)]);
        assert_eq!(tl.erase_ranges, vec![(3, 4)]);
        assert_eq!(tl.zero_ranges, vec![(8, 9)]);
    }

    #[test]
    fn default_output_cases() {
        assert_eq!(
            default_output(Path::new("system.new.dat")),
            PathBuf::from("system.img")
        );
        assert_eq!(
            default_output(Path::new("system.new.dat.br")),
            PathBuf::from("system.img")
        );
        assert_eq!(
            default_output(Path::new("system.new")),
            PathBuf::from("system.img")
        );
        assert_eq!(
            default_output(Path::new("/tmp/system.img"))
            .parent()
            .unwrap(),
            Path::new("/tmp")
        );
        assert_eq!(
            default_output(Path::new("/tmp/system.new.dat.br")),
            PathBuf::from("/tmp/system.img")
        );
        assert_eq!(
            default_output(Path::new("vendor.new.dat")),
            PathBuf::from("vendor.img")
        );
    }

    #[test]
    fn plain_new_dat() {
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let dat = dir.path().join("system.new.dat");
        std::fs::write(&dat, &data).unwrap();
        let out = dir.path().join("system.img");
        let stats = sdat2img_with_stats(&tl, &dat, &out).unwrap();
        assert_eq!(stats.version, 4);
        assert_eq!(stats.blocks_written, 4);
        assert_eq!(stats.output_size, 10 * 4096);
        let img = std::fs::read(&out).unwrap();
        assert_eq!(img.len(), 10 * 4096);
        assert_eq!(&img[0..4096], &data[0..4096]);
        assert_eq!(&img[4096..8192], &data[4096..8192]);
        assert!(img[8192..3 * 4096].iter().all(|&b| b == 0));
        assert_eq!(&img[5 * 4096..6 * 4096], &data[8192..12288]);
        assert_eq!(&img[6 * 4096..7 * 4096], &data[12288..16384]);
        assert!(img[7 * 4096..].iter().all(|&b| b == 0));
    }

    #[test]
    fn brotli_new_dat_br() {
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let dat = dir.path().join("system.new.dat.br");
        {
            let mut w = brotli::CompressorWriter::new(Vec::new(), 4096, 6, 22);
            w.write_all(&data).unwrap();
            let compressed = w.into_inner();
            std::fs::write(&dat, &compressed).unwrap();
        }
        let out = dir.path().join("system.img");
        let stats = sdat2img_with_stats(&tl, &dat, &out).unwrap();
        assert_eq!(stats.blocks_written, 4);
        let img = std::fs::read(&out).unwrap();
        assert_eq!(&img[0..4096], &data[0..4096]);
        assert_eq!(&img[5 * 4096..7 * 4096], &data[8192..16384]);
    }

    #[test]
    fn segmented_new_dat() {
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let dat = dir.path().join("system.new.dat");
        let split = 5000usize; // not block-aligned on purpose
        std::fs::write(&dat, &data[..split]).unwrap();
        std::fs::write(
            dir.path().join("system.new.dat.1"),
            &data[split..],
        )
        .unwrap();
        let out = dir.path().join("system.img");
        sdat2img(&tl, &dat, &out).unwrap();
        let img = std::fs::read(&out).unwrap();
        assert_eq!(&img[0..4096], &data[0..4096]);
        assert_eq!(&img[4096..8192], &data[4096..8192]);
        assert_eq!(&img[5 * 4096..7 * 4096], &data[8192..16384]);
    }

    #[test]
    fn segmented_brotli() {
        // For .br input the continuation is "<input>.br.1" (reference naming).
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let compressed = {
            let mut w = brotli::CompressorWriter::new(Vec::new(), 4096, 6, 22);
            w.write_all(&data).unwrap();
            w.into_inner()
        };
        let dat = dir.path().join("system.new.dat.br");
        let split = compressed.len() / 2;
        std::fs::write(&dat, &compressed[..split]).unwrap();
        std::fs::write(
            dir.path().join("system.new.dat.br.1"),
            &compressed[split..],
        )
        .unwrap();
        let out = dir.path().join("system.img");
        sdat2img(&tl, &dat, &out).unwrap();
        let img = std::fs::read(&out).unwrap();
        assert_eq!(&img[0..4096], &data[0..4096]);
        assert_eq!(&img[5 * 4096..7 * 4096], &data[8192..16384]);
    }
}
