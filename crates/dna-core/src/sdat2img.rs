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

fn parse_transfer_list_internal(text: &str) -> Result<(TransferList, u64)> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.iter().all(|l| l.trim().is_empty()) {
        return Err(DnaError::format("transfer.list is empty"));
    }
    let mut idx = 0usize;
    while idx < lines.len() && lines[idx].trim().is_empty() {
        idx += 1;
    }
    let version: u32 = lines[idx]
        .trim()
        .parse()
        .map_err(|_| DnaError::format("Invalid transfer.list version"))?;
    idx += 1;
    if !(1..=4).contains(&version) {
        return Err(DnaError::unsupported(format!(
            "Unsupported transfer.list version: {}",
            version
        )));
    }
    if idx >= lines.len() {
        return Err(DnaError::format("transfer.list is truncated"));
    }
    let total_blocks: u64 = lines[idx].trim().parse().unwrap_or(0);
    idx += 1;

    let mut block_size: u64 = BLOCK_SIZE;
    if version >= 2 {
        // stash entries needed simultaneously
        if idx < lines.len() {
            idx += 1;
        }
        // max blocks stashed simultaneously
        if idx < lines.len() {
            idx += 1;
        }
        // v3+ may carry an explicit block-size line (a single number).
        // Commands are alphabetic, so a lone numeric line here can only
        // be that header field. Fixtures without it (first command line
        // follows immediately) are unaffected.
        if version >= 3 && idx < lines.len() {
            let cand = lines[idx].trim();
            let is_single_number = !cand.is_empty()
                && !cand.chars().any(|c| c.is_whitespace() || c == ',');
            if is_single_number {
                if let Ok(v) = cand.parse::<u64>() {
                    if v > 0 && v <= (1u64 << 24) {
                        block_size = v;
                        idx += 1;
                    }
                }
            }
        }
    }

    let mut tl = TransferList {
        version,
        total_blocks,
        new_ranges: Vec::new(),
        erase_ranges: Vec::new(),
        zero_ranges: Vec::new(),
    };

    while idx < lines.len() {
        let line = lines[idx].trim();
        idx += 1;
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

    Ok((tl, block_size))
}

pub fn parse_transfer_list(text: &str) -> Result<TransferList> {
    Ok(parse_transfer_list_internal(text)?.0)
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

pub fn has_br_extension(path: &Path) -> bool {
    path.to_string_lossy().ends_with(".br")
}

/// Segmented input: main file is segment 0, followed by `<input>.1` ..
/// `<input>.99`, stopping at the first missing number. For a `.br` input
/// the parts are therefore `<input>.br.1`, `<input>.br.2`, ... exactly as
/// in the reference implementation. If that naming yields no continuation
/// for a `.br` input, the alternative `<stem>.1.br`, `<stem>.2.br`, ...
/// naming (stem = input without `.br`) is honoured as a fallback.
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
    if parts.len() <= 1 && has_br_extension(input) {
        let s = input.to_string_lossy().into_owned();
        let stem = &s[..s.len() - 3];
        let mut alt: Vec<PathBuf> = Vec::new();
        if input.exists() {
            alt.push(input.to_path_buf());
        }
        for n in 1..=99u32 {
            let part = PathBuf::from(format!("{}.{}.br", stem, n));
            if !part.exists() {
                break;
            }
            alt.push(part);
        }
        if alt.len() > parts.len() {
            parts = alt;
        }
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
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.cur.is_none() {
                if self.index >= self.parts.len() {
                    return Ok(0);
                }
                let path = self.parts[self.index].clone();
                match File::open(&path) {
                    Ok(f) => self.cur = Some(f),
                    Err(e) => return Err(e),
                }
            }
            let cur = self.cur.as_mut().unwrap();
            match cur.read(buf) {
                Ok(0) => {
                    self.cur = None;
                    self.index += 1;
                }
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

/// Read a transfer list, transparently Brotli-decompressing it when the
/// path ends in `.br` (segmented `.br.1` / `.1.br` parts included).
pub fn read_transfer_list_text(path: &Path) -> Result<String> {
    let parts = segmented_parts(path);
    if parts.iter().all(|p| !p.exists()) {
        return Err(DnaError::format(format!(
            "Cannot open transfer.list: {}",
            path.display()
        )));
    }
    let reader = SegmentedReader::new(path);
    let is_br = has_br_extension(path);
    let mut boxed: Box<dyn Read> = if is_br {
        Box::new(brotli::Decompressor::new(reader, 1 << 20))
    } else {
        Box::new(reader)
    };
    let mut text = String::new();
    boxed.read_to_string(&mut text).map_err(|_| {
        if is_br {
            DnaError::format(format!(
                "Cannot decompress transfer.list.br: {}",
                path.display()
            ))
        } else {
            DnaError::format(format!(
                "Cannot open transfer.list: {}",
                path.display()
            ))
        }
    })?;
    Ok(text)
}

fn push_unique(v: &mut Vec<PathBuf>, p: PathBuf) {
    if !v.contains(&p) {
        v.push(p);
    }
}

/// Locate the transfer list belonging to a `new.dat` / `new.dat.br` file.
/// Searches, in order, the `.transfer.list[.br]` sibling derived from the
/// dat name, the `<prefix>.transfer.list[.br]` sibling, and finally a
/// plain `transfer.list[.br]` in the same directory. Returns the first
/// candidate that exists.
pub fn find_transfer_list(new_dat: &Path) -> Option<PathBuf> {
    let s = new_dat.to_string_lossy().into_owned();
    let mut bases: Vec<String> = vec![s.clone()];
    if let Some(stripped) = s.strip_suffix(".br") {
        let stripped = stripped.to_string();
        if !bases.contains(&stripped) {
            bases.push(stripped);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for base in &bases {
        for (from, to) in [
            (".new.dat.br", ".transfer.list.br"),
            (".new.dat.br", ".transfer.list"),
            (".new.dat", ".transfer.list.br"),
            (".new.dat", ".transfer.list"),
            (".dat.br", ".transfer.list.br"),
            (".dat.br", ".transfer.list"),
            (".new.br", ".transfer.list.br"),
            (".new.br", ".transfer.list"),
        ] {
            if let Some(pos) = base.rfind(from) {
                let mut cand = base.clone();
                cand.replace_range(pos..pos + from.len(), to);
                push_unique(&mut candidates, PathBuf::from(cand));
            }
        }
    }
    if let Some(parent) = new_dat.parent() {
        if let Some(fname) = new_dat.file_name() {
            let fname = fname.to_string_lossy().into_owned();
            if let Some(dot) = fname.find('.') {
                let prefix = &fname[..dot];
                if !prefix.is_empty() {
                    push_unique(
                        &mut candidates,
                        parent.join(format!("{}.transfer.list", prefix)),
                    );
                    push_unique(
                        &mut candidates,
                        parent.join(format!("{}.transfer.list.br", prefix)),
                    );
                }
            }
        }
        push_unique(&mut candidates, parent.join("transfer.list"));
        push_unique(&mut candidates, parent.join("transfer.list.br"));
    }
    for c in &candidates {
        if c.exists() {
            return Some(c.clone());
        }
    }
    None
}

/// The transfer-list path that would be expected for `new_dat`, whether
/// or not it exists (existing sibling if found, otherwise the derived
/// `.transfer.list` name).
pub fn default_transfer_list(new_dat: &Path) -> PathBuf {
    if let Some(p) = find_transfer_list(new_dat) {
        return p;
    }
    let s = new_dat.to_string_lossy().into_owned();
    let base = s.strip_suffix(".br").unwrap_or(&s).to_string();
    for from in [".new.dat", ".dat", ".new"] {
        if let Some(pos) = base.rfind(from) {
            let mut cand = base.clone();
            cand.replace_range(pos..pos + from.len(), ".transfer.list");
            return PathBuf::from(cand);
        }
    }
    match new_dat.parent() {
        Some(parent) => parent.join("transfer.list"),
        None => PathBuf::from("transfer.list"),
    }
}

/// Convert a `.new.dat[.br]` file whose transfer list sits next to it
/// (the `dat-br` workflow). The transfer list may itself be plain or
/// `.br`-compressed. Output defaults to [`default_output`].
pub fn convert_dat_br(new_dat: &Path, out: Option<&Path>) -> Result<PathBuf> {
    let tl = find_transfer_list(new_dat).ok_or_else(|| {
        DnaError::format(format!(
            "Cannot find transfer.list for {} (expected {} or {})",
            new_dat.display(),
            default_transfer_list(new_dat).display(),
            new_dat.display()
        ))
    })?;
    let out_path = out
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| default_output(new_dat));
    sdat2img(&tl, new_dat, &out_path)?;
    Ok(out_path)
}

/// Alias for [`convert_dat_br`] with an explicit output path.
pub fn sdat2img_auto(new_dat: &Path, out: Option<&Path>) -> Result<PathBuf> {
    convert_dat_br(new_dat, out)
}

/// Explicit-transfer-list form of the dat-br conversion; identical to
/// [`sdat2img`], which already handles `.br` inputs transparently.
pub fn sdat2img_dat_br(transfer_list: &Path, new_dat: &Path, out: &Path) -> Result<()> {
    sdat2img(transfer_list, new_dat, out)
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
    let text = read_transfer_list_text(transfer_list)?;
    let (tl, block_size) = parse_transfer_list_internal(&text)?;
    let block_size = if block_size == 0 { BLOCK_SIZE } else { block_size };
    if block_size > (1u64 << 24) {
        return Err(DnaError::format(format!(
            "Invalid block size in transfer.list: {}",
            block_size
        )));
    }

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
        .checked_mul(block_size)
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
    let mut buf = vec![0u8; block_size as usize];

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
            outfile.seek(SeekFrom::Start(blk * block_size))?;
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

    fn compress(data: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut w = brotli::CompressorWriter::new(Vec::new(), 4096, 6, 22);
        w.write_all(data).unwrap();
        w.into_inner()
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

    fn check_image(img: &[u8], data: &[u8]) {
        assert_eq!(img.len(), 10 * 4096);
        assert_eq!(&img[0..4096], &data[0..4096]);
        assert_eq!(&img[4096..8192], &data[4096..8192]);
        assert!(img[8192..3 * 4096].iter().all(|&b| b == 0));
        assert_eq!(&img[5 * 4096..6 * 4096], &data[8192..12288]);
        assert_eq!(&img[6 * 4096..7 * 4096], &data[12288..16384]);
        assert!(img[7 * 4096..].iter().all(|&b| b == 0));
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
    fn parse_v3_with_block_size_line() {
        let text = "3\n4\n0\n0\n4096\nnew 2,0,2\n";
        let (tl, block_size) = parse_transfer_list_internal(text).unwrap();
        assert_eq!(block_size, 4096);
        assert_eq!(tl.new_ranges, vec![(0, 2)]);
        let tl2 = parse_transfer_list(text).unwrap();
        assert_eq!(tl2.new_ranges, vec![(0, 2)]);
        // v4 without a block-size line must not swallow the first command.
        let tl3 = parse_transfer_list("4\n10\n0\n0\nnew 4,0,2,5,7\n").unwrap();
        assert_eq!(tl3.new_ranges, vec![(0, 2), (5, 7)]);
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
        check_image(&img, &data);
    }

    #[test]
    fn brotli_new_dat_br() {
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let dat = dir.path().join("system.new.dat.br");
        std::fs::write(&dat, compress(&data)).unwrap();
        let out = dir.path().join("system.img");
        let stats = sdat2img_with_stats(&tl, &dat, &out).unwrap();
        assert_eq!(stats.blocks_written, 4);
        let img = std::fs::read(&out).unwrap();
        check_image(&img, &data);
    }

    #[test]
    fn transfer_list_br_and_dat_br() {
        let dir = tempfile::tempdir().unwrap();
        let tl_text = "4\n10\n0\n0\nnew 4,0,2,5,7\nerase 2,3,4\nzero 2,8,9\n";
        let tl = dir.path().join("system.transfer.list.br");
        std::fs::write(&tl, compress(tl_text.as_bytes())).unwrap();
        assert_eq!(read_transfer_list_text(&tl).unwrap(), tl_text);
        let data = sample_data();
        let dat = dir.path().join("system.new.dat.br");
        std::fs::write(&dat, compress(&data)).unwrap();
        let out = dir.path().join("system.img");
        sdat2img(&tl, &dat, &out).unwrap();
        let img = std::fs::read(&out).unwrap();
        check_image(&img, &data);
    }

    #[test]
    fn find_transfer_list_cases() {
        let dir = tempfile::tempdir().unwrap();
        let dat = dir.path().join("system.new.dat.br");
        assert!(find_transfer_list(&dat).is_none());
        std::fs::write(dir.path().join("system.transfer.list"), "4\n0\n0\n0\n").unwrap();
        assert_eq!(
            find_transfer_list(&dat),
            Some(dir.path().join("system.transfer.list"))
        );
        assert_eq!(
            default_transfer_list(&dir.path().join("vendor.new.dat.br")),
            dir.path().join("vendor.transfer.list")
        );
    }

    #[test]
    fn convert_dat_br_auto_discovers_transfer_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("system.transfer.list"),
            "4\n10\n0\n0\nnew 4,0,2,5,7\nerase 2,3,4\nzero 2,8,9\n",
        )
        .unwrap();
        let data = sample_data();
        let dat = dir.path().join("system.new.dat.br");
        std::fs::write(&dat, compress(&data)).unwrap();
        let out = convert_dat_br(&dat, None).unwrap();
        assert_eq!(out, dir.path().join("system.img"));
        let img = std::fs::read(&out).unwrap();
        check_image(&img, &data);
    }

    #[test]
    fn convert_dat_br_with_br_transfer_list() {
        let dir = tempfile::tempdir().unwrap();
        let tl_text = "4\n10\n0\n0\nnew 4,0,2,5,7\nerase 2,3,4\nzero 2,8,9\n";
        std::fs::write(
            dir.path().join("system.transfer.list.br"),
            compress(tl_text.as_bytes()),
        )
        .unwrap();
        let data = sample_data();
        let dat = dir.path().join("system.new.dat.br");
        std::fs::write(&dat, compress(&data)).unwrap();
        let out = convert_dat_br(&dat, None).unwrap();
        assert_eq!(out, dir.path().join("system.img"));
        let img = std::fs::read(&out).unwrap();
        check_image(&img, &data);
    }

    #[test]
    fn convert_dat_br_missing_transfer_list_fails() {
        let dir = tempfile::tempdir().unwrap();
        let dat = dir.path().join("system.new.dat.br");
        std::fs::write(&dat, compress(&sample_data())).unwrap();
        assert!(convert_dat_br(&dat, None).is_err());
    }

    #[test]
    fn segmented_new_dat() {
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let dat = dir.path().join("system.new.dat");
        let split = 5000usize; // not block-aligned on purpose
        std::fs::write(&dat, &data[..split]).unwrap();
        std::fs::write(dir.path().join("system.new.dat.1"), &data[split..]).unwrap();
        let out = dir.path().join("system.img");
        sdat2img(&tl, &dat, &out).unwrap();
        let img = std::fs::read(&out).unwrap();
        check_image(&img, &data);
    }

    #[test]
    fn segmented_brotli() {
        // For .br input the continuation is "<input>.br.1" (reference naming).
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let compressed = compress(&data);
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
        check_image(&img, &data);
    }

    #[test]
    fn segmented_brotli_alt_naming() {
        // Alternative continuation naming: "<stem>.1.br".
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let data = sample_data();
        let compressed = compress(&data);
        let dat = dir.path().join("system.new.dat.br");
        let split = compressed.len() / 2;
        std::fs::write(&dat, &compressed[..split]).unwrap();
        std::fs::write(
            dir.path().join("system.new.dat.1.br"),
            &compressed[split..],
        )
        .unwrap();
        let out = dir.path().join("system.img");
        sdat2img(&tl, &dat, &out).unwrap();
        let img = std::fs::read(&out).unwrap();
        check_image(&img, &data);
    }

    #[test]
    fn truncated_brotli_fails() {
        let dir = tempfile::tempdir().unwrap();
        let tl = write_v4(dir.path());
        let compressed = compress(&sample_data());
        let dat = dir.path().join("system.new.dat.br");
        std::fs::write(&dat, &compressed[..compressed.len() / 2]).unwrap();
        let out = dir.path().join("system.img");
        assert!(sdat2img(&tl, &dat, &out).is_err());
    }
}
