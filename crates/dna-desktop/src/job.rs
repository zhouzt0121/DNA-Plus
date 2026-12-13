//! Non-UI job runner for dna-desktop.
//!
//! This module has no Slint dependency so it can be unit-tested with
//! plain `cargo test`. The UI layer (`main.rs`) spawns `run_job` on a
//! background thread and forwards log/progress through an mpsc channel.

use dna_core::{DnaError, Result};
use std::path::{Path, PathBuf};

/// Kinds of work the desktop app can dispatch to dna-core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    /// Extract an image (sparse `img` in Phase 1).
    Extract,
    /// Android sparse -> raw.
    Simg2Img,
    /// Raw -> Android sparse.
    Img2Simg,
    /// `transfer.list` + `new.dat[.br]` -> raw `img`.
    Sdat2Img,
    /// Detect a file type via `dna_core::gettype` (output unused).
    GetType,
    /// Directory/file size via `dna_core::getsize` (output unused).
    GetSize,
}

/// A single unit of work.
#[derive(Debug, Clone)]
pub struct JobRequest {
    pub kind: JobKind,
    pub input: PathBuf,
    pub output: PathBuf,
}

impl JobRequest {
    pub fn new(kind: JobKind, input: impl Into<PathBuf>, output: impl Into<PathBuf>) -> Self {
        Self {
            kind,
            input: input.into(),
            output: output.into(),
        }
    }
}

/// Events sent from the worker thread back to the UI thread.
#[derive(Debug)]
pub enum JobEvent {
    Log(String),
    /// Coarse progress, 0..=100.
    Progress(u8),
    /// `Ok(message)` on success, `Err(message)` on failure.
    Done(std::result::Result<String, String>),
}

pub fn needs_output(kind: JobKind) -> bool {
    !matches!(kind, JobKind::GetType | JobKind::GetSize)
}

/// Validate a request before any thread is spawned.
pub fn validate(req: &JobRequest) -> Result<()> {
    if req.input.as_os_str().is_empty() {
        return Err(DnaError::invalid("input path is empty"));
    }
    if !req.input.exists() {
        return Err(DnaError::invalid(format!(
            "input does not exist: {}",
            req.input.display()
        )));
    }
    if needs_output(req.kind) && req.output.as_os_str().is_empty() {
        return Err(DnaError::invalid("output path is empty"));
    }
    if needs_output(req.kind) {
        if let Some(parent) = req.output.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err(DnaError::invalid(format!(
                    "output directory does not exist: {}",
                    parent.display()
                )));
            }
        }
    }
    Ok(())
}

/// Default output path inside the configured output directory
/// (Settings page). Returns an empty path when no output directory
/// is configured or the job kind does not produce a file.
pub fn default_output(input: &Path, kind: JobKind, out_dir: &Path) -> PathBuf {
    if out_dir.as_os_str().is_empty() || !needs_output(kind) {
        return PathBuf::new();
    }
    if input
        .file_name()
        .map(|n| n == "transfer.list")
        .unwrap_or(false)
    {
        return out_dir.join("system.img");
    }
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output".to_string());
    match kind {
        JobKind::Img2Simg => out_dir.join(format!("{stem}.sparse.img")),
        JobKind::Extract | JobKind::Simg2Img | JobKind::Sdat2Img => {
            out_dir.join(format!("{stem}.img"))
        }
        JobKind::GetType | JobKind::GetSize => PathBuf::new(),
    }
}

/// Resolve the effective output file for `Extract` jobs: when the user
/// picked an existing directory, place `<stem>.img` inside it.
fn resolve_extract_output(output: &Path, input: &Path) -> PathBuf {
    if output.is_dir() {
        let stem = input
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "extracted".to_string());
        output.join(format!("{stem}.img"))
    } else {
        output.to_path_buf()
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut idx = 0usize;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[idx])
    }
}

/// Run a job synchronously, reporting log lines and coarse progress
/// (0..=100). Intended to be called on a background thread by the UI.
pub fn run_job(
    req: &JobRequest,
    log: &mut dyn FnMut(String),
    progress: &mut dyn FnMut(u8),
) -> Result<()> {
    validate(req)?;
    progress(0);

    let input = &req.input;
    progress(10);
    let result = match req.kind {
        JobKind::GetType => {
            let ty = dna_core::gettype::gettype(input)?;
            log(format!("类型: {ty} ({})", input.display()));
            Ok(())
        }
        JobKind::GetSize => {
            let size = dna_core::getsize::dir_size(input);
            log(format!("大小: {size} 字节 ({})", input.display()));
            log(format!("大小(可读): {}", human_size(size)));
            Ok(())
        }
        JobKind::Simg2Img => {
            log(format!("sparse -> raw: {}", input.display()));
            dna_core::sparse::simg2img(&[input.clone()], &req.output)
        }
        JobKind::Img2Simg => {
            log(format!("raw -> sparse: {}", input.display()));
            dna_core::sparse::img2simg(input, &req.output, 4096, true)
        }
        JobKind::Sdat2Img => {
            let dir = input.parent().unwrap_or_else(|| Path::new("."));
            let dat = dir.join("new.dat");
            let dat_br = dir.join("new.dat.br");
            let new_dat = if dat.exists() {
                dat
            } else if dat_br.exists() {
                dat_br
            } else {
                return Err(DnaError::invalid(format!(
                    "new.dat (or new.dat.br) not found next to {}",
                    input.display()
                )));
            };
            log(format!(
                "sdat2img: {} + {} -> {}",
                input.display(),
                new_dat.display(),
                req.output.display()
            ));
            dna_core::sdat2img::sdat2img(input, &new_dat, &req.output)
        }
        JobKind::Extract => {
            let ty = dna_core::gettype::gettype(input)?;
            log(format!("类型: {ty} ({})", input.display()));
            if dna_core::sparse::is_sparse(input) {
                let out = resolve_extract_output(&req.output, input);
                log(format!("sparse 镜像，解包到: {}", out.display()));
                match out.parent() {
                    Some(p) if !p.as_os_str().is_empty() => {
                        std::fs::create_dir_all(p)?;
                    }
                    _ => {}
                }
                dna_core::sparse::simg2img(&[input.clone()], &out)
            } else {
                Err(DnaError::unsupported(format!(
                    "extract for type '{ty}' is not wired up in the desktop \
                     Phase 1 build yet (sparse img supported); use the dna CLI \
                     for this format"
                )))
            }
        }
    };

    match &result {
        Ok(()) => {
            log("完成".to_string());
            progress(100);
        }
        Err(e) => {
            log(format!("错误: {e}"));
        }
    }
    result
}

/// Convenience wrapper used by the 解包 page.
pub fn run_extract(
    input: &Path,
    output: &Path,
    log: &mut dyn FnMut(String),
    progress: &mut dyn FnMut(u8),
) -> Result<()> {
    run_job(
        &JobRequest::new(JobKind::Extract, input, output),
        log,
        progress,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn collect() -> (Vec<String>, Vec<u8>) {
        (Vec::new(), Vec::new())
    }

    #[test]
    fn validate_rejects_empty_input() {
        let req = JobRequest::new(JobKind::Extract, "", "out.img");
        assert!(validate(&req).is_err());
    }

    #[test]
    fn validate_rejects_missing_input() {
        let req = JobRequest::new(JobKind::GetType, "/definitely/not/here.bin", "");
        assert!(validate(&req).is_err());
    }

    #[test]
    fn validate_rejects_empty_output_when_needed() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("a.img");
        std::fs::write(&input, b"x").unwrap();
        let req = JobRequest::new(JobKind::Simg2Img, &input, "");
        assert!(validate(&req).is_err());
        // GetType / GetSize do not need an output path.
        let req = JobRequest::new(JobKind::GetType, &input, "");
        assert!(validate(&req).is_ok());
        let req = JobRequest::new(JobKind::GetSize, &input, "");
        assert!(validate(&req).is_ok());
    }

    #[test]
    fn gettype_job_logs_type() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("hello.txt");
        std::fs::write(&input, b"hello dna-plus\n").unwrap();
        let req = JobRequest::new(JobKind::GetType, &input, "");
        let (mut logs, mut prog) = collect();
        run_job(
            &req,
            &mut |s: String| logs.push(s),
            &mut |p: u8| prog.push(p),
        )
        .unwrap();
        assert!(!logs.is_empty());
        assert!(logs.iter().any(|l| l.contains("类型")));
        assert_eq!(prog.last(), Some(&100));
    }

    #[test]
    fn getsize_job_logs_size() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("sub");
        std::fs::create_dir_all(&input).unwrap();
        std::fs::write(input.join("a.bin"), vec![1u8; 100]).unwrap();
        std::fs::write(input.join("b.bin"), vec![2u8; 23]).unwrap();
        let req = JobRequest::new(JobKind::GetSize, &input, "");
        let (mut logs, mut prog) = collect();
        run_job(
            &req,
            &mut |s: String| logs.push(s),
            &mut |p: u8| prog.push(p),
        )
        .unwrap();
        assert!(logs.iter().any(|l| l.contains("大小")), "logs: {logs:?}");
        assert_eq!(prog.last(), Some(&100));
    }

    #[test]
    fn default_output_uses_settings_dir() {
        let out = Path::new("/tmp/dna-out");
        assert_eq!(
            default_output(Path::new("/x/boot.img"), JobKind::Simg2Img, out),
            PathBuf::from("/tmp/dna-out/boot.img")
        );
        assert_eq!(
            default_output(Path::new("/x/boot.img"), JobKind::Img2Simg, out),
            PathBuf::from("/tmp/dna-out/boot.sparse.img")
        );
        assert_eq!(
            default_output(
                Path::new("/x/transfer.list"),
                JobKind::Sdat2Img,
                out
            ),
            PathBuf::from("/tmp/dna-out/system.img")
        );
        assert!(default_output(
            Path::new("/x/boot.img"),
            JobKind::GetType,
            out
        )
        .as_os_str()
        .is_empty());
        assert!(default_output(
            Path::new("/x/boot.img"),
            JobKind::Simg2Img,
            Path::new("")
        )
        .as_os_str()
        .is_empty());
    }

    #[test]
    fn img2simg_then_simg2img_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("raw.img");
        let sparse_path = dir.path().join("raw-sparse.img");
        let back = dir.path().join("back.img");

        let data: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
        let mut f = std::fs::File::create(&raw).unwrap();
        f.write_all(&data).unwrap();
        drop(f);

        let (mut logs, mut prog) = collect();
        let mut log = |s: String| logs.push(s);
        let mut progress = |p: u8| prog.push(p);

        run_job(
            &JobRequest::new(JobKind::Img2Simg, &raw, &sparse_path),
            &mut log,
            &mut progress,
        )
        .unwrap();
        assert!(sparse_path.exists());

        run_job(
            &JobRequest::new(JobKind::Simg2Img, &sparse_path, &back),
            &mut log,
            &mut progress,
        )
        .unwrap();

        assert_eq!(std::fs::read(&back).unwrap(), data);
    }

    #[test]
    fn extract_sparse_into_directory() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("boot.img");
        let sparse_path = dir.path().join("boot-sparse.img");
        let out_dir = dir.path().join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        std::fs::write(&raw, vec![7u8; 4096]).unwrap();

        let (mut logs, mut prog) = collect();
        let mut log = |s: String| logs.push(s);
        let mut progress = |p: u8| prog.push(p);

        run_job(
            &JobRequest::new(JobKind::Img2Simg, &raw, &sparse_path),
            &mut log,
            &mut progress,
        )
        .unwrap();
        run_extract(&sparse_path, &out_dir, &mut log, &mut progress).unwrap();

        let produced = out_dir.join("boot-sparse.img");
        assert!(produced.exists(), "expected {produced:?} to exist");
        assert_eq!(std::fs::read(&produced).unwrap(), vec![7u8; 4096]);
    }

    #[test]
    fn extract_unsupported_type_errors() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("plain.txt");
        let output = dir.path().join("out.img");
        std::fs::write(&input, b"not an image").unwrap();
        let (mut logs, mut prog) = collect();
        let err = run_extract(
            &input,
            &output,
            &mut |s: String| logs.push(s),
            &mut |p: u8| prog.push(p),
        )
        .unwrap_err();
        assert!(matches!(err, DnaError::Unsupported(_)), "got {err:?}");
    }
}
