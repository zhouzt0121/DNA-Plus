//! JNI bridge for the DNA+ Android app.
//!
//! Kotlin class: `com.dnaplus.core.Native`
//! ```kotlin
//! interface ProgressCallback {
//!     fun onStart(jobId: Long)
//!     fun onLog(line: String)
//!     fun onProgress(percent: Int)
//! }
//! object Native {
//!     external fun version(): String                 // JSON
//!     external fun listTools(): String               // JSON array
//!     external fun run(argsJson: String, callback: ProgressCallback?): Int
//!     external fun cancel(jobId: Long): Boolean
//!     external fun detectType(path: String): String  // JSON
//! }
//! ```
//!
//! All JNI entry points catch panics and never unwind across the FFI
//! boundary. All return values are JSON strings (except `run`/`cancel`).
//!
//! The pure-Rust logic lives in [`api`] and has no JNI dependency, so it
//! is unit-testable on the host. The JNI layer is a thin adapter that
//! forwards log/progress events to the Kotlin callback and registers
//! jobs so [`api::cancel_job`] can cancel a running job from any thread.
//!
//! Dispatch note: `crates/dna-cli/src/cmds/mod.rs` owns the canonical
//! CLI dispatch (`cmds::dispatch`). The CLI commands print to
//! stdout/stderr and may call `process::exit`, which is unsuitable
//! in-process on Android. This crate therefore mirrors that dispatch
//! table (see [`api::TOOLS`]) but executes through `dna_core` directly,
//! emitting log/progress events and honouring cancellation between
//! steps. Tools not yet wired to a core call report `unsupported`
//! in their result JSON instead of panicking.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_VERSION_1_6};
use jni::JNIEnv;

// ---------------------------------------------------------------------------
// Pure-Rust, JNI-free API layer
// ---------------------------------------------------------------------------

pub mod api {
    use super::*;

    /// Sink receiving log lines / progress from a running job.
    /// Implementations must be cheap and must not panic.
    pub trait EventSink {
        fn on_start(&mut self, _job_id: i64) {}
        fn on_log(&mut self, _line: &str) {}
        fn on_progress(&mut self, _percent: u8) {}
    }

    /// Sink that discards everything (handy for tests / fire-and-forget).
    #[derive(Default)]
    pub struct NullSink;
    impl EventSink for NullSink {}

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ToolInfo {
        pub name: &'static str,
        /// Whether this JNI layer can execute it in-process today.
        pub available: bool,
    }

    /// Mirror of `dna_cli::cmds::TOOLS`. Keep in sync with
    /// `crates/dna-cli/src/cmds/mod.rs`.
    pub const TOOLS: &[ToolInfo] = &[
        ToolInfo { name: "zstd", available: false },
        ToolInfo { name: "unzip", available: false },
        ToolInfo { name: "gettype", available: true },
        ToolInfo { name: "getsize", available: true },
        ToolInfo { name: "fspatch", available: true },
        ToolInfo { name: "extract", available: true },
        ToolInfo { name: "repack_boot", available: false },
        ToolInfo { name: "sdat2img", available: true },
        ToolInfo { name: "dat_br", available: false },
        ToolInfo { name: "mke2fs", available: false },
        ToolInfo { name: "resize2fs", available: false },
        ToolInfo { name: "mkerofs", available: false },
        ToolInfo { name: "lpunpack", available: true },
        ToolInfo { name: "lpmake", available: false },
        ToolInfo { name: "img2simg", available: true },
        ToolInfo { name: "simg2img", available: true },
        ToolInfo { name: "payload", available: true },
        ToolInfo { name: "payloadpack", available: false },
    ];

    pub fn is_tool(name: &str) -> bool {
        TOOLS.iter().any(|t| t.name == name)
    }

    pub fn tool_available(name: &str) -> bool {
        TOOLS.iter().find(|t| t.name == name).map(|t| t.available).unwrap_or(false)
    }

    // --- job registry / cancellation -------------------------------------

    struct Registry {
        next_id: AtomicI64,
        jobs: Mutex<HashMap<i64, Arc<AtomicBool>>>,
    }

    fn registry() -> &'static Registry {
        static REG: OnceLock<Registry> = OnceLock::new();
        REG.get_or_init(|| Registry {
            next_id: AtomicI64::new(0),
            jobs: Mutex::new(HashMap::new()),
        })
    }

    /// Register a job; returns `(job_id, cancel_flag)`.
    pub fn register_job() -> (i64, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        let id = registry().next_id.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut map) = registry().jobs.lock() {
            map.insert(id, Arc::clone(&flag));
        }
        (id, flag)
    }

    pub fn unregister_job(job_id: i64) {
        if let Ok(mut map) = registry().jobs.lock() {
            map.remove(&job_id);
        }
    }

    /// Request cancellation of a running job. Returns `true` if the job
    /// was found (and flagged). Cancellation is cooperative: the running
    /// job checks the flag between steps and stops with code 130.
    pub fn cancel_job(job_id: i64) -> bool {
        if let Ok(map) = registry().jobs.lock() {
            if let Some(flag) = map.get(&job_id) {
                flag.store(true, Ordering::SeqCst);
                return true;
            }
        }
        false
    }

    pub fn is_cancelled(flag: &AtomicBool) -> bool {
        flag.load(Ordering::SeqCst)
    }

    // --- JSON helpers ------------------------------------------------------

    pub fn json_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }

    pub fn ok_json(code: i32, tool: &str, extra: &str) -> String {
        format!(
            "{{\"ok\":true,\"code\":{code},\"tool\":\"{}\"{extra}}}",
            json_escape(tool)
        )
    }

    pub fn err_json(code: i32, tool: &str, err: &str) -> String {
        format!(
            "{{\"ok\":false,\"code\":{code},\"tool\":\"{}\",\"error\":\"{}\"}}",
            json_escape(tool),
            json_escape(err)
        )
    }

    // --- simple public queries ---------------------------------------------

    pub fn version_string() -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    pub fn version_json() -> String {
        format!(
            "{{\"name\":\"DNA+\",\"version\":\"{}\",\"core\":\"{}\"}}",
            json_escape(version_string()),
            json_escape(version_string())
        )
    }

    pub fn list_tools_json() -> String {
        let mut out = String::from("[");
        for (i, t) in TOOLS.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"name\":\"{}\",\"available\":{}}}",
                json_escape(t.name),
                t.available
            ));
        }
        out.push(']');
        out
    }

    pub fn detect_type_json(path: &str) -> String {
        let p = Path::new(path);
        let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        match dna_core::gettype::gettype(p) {
            Ok(t) => format!(
                "{{\"ok\":true,\"path\":\"{}\",\"type\":\"{}\",\"size\":{size}}}",
                json_escape(path),
                json_escape(t)
            ),
            Err(e) => format!(
                "{{\"ok\":false,\"path\":\"{}\",\"type\":null,\"size\":{size},\"error\":\"{}\"}}",
                json_escape(path),
                json_escape(&e.to_string())
            ),
        }
    }

    // --- args parsing --------------------------------------------------------
    //
    // Accepts a JSON array of strings: `["gettype","/path"]`
    // (with `\"`, `\\`, `\n`, `\t`, `\uXXXX` escapes). As a convenience a
    // bare whitespace-separated string is also accepted when it does not
    // start with '['.

    pub fn parse_args_json(s: &str) -> std::result::Result<Vec<String>, String> {
        let t = s.trim();
        if t.is_empty() {
            return Ok(Vec::new());
        }
        if !t.starts_with('[') {
            return Ok(t.split_whitespace().map(|p| p.to_string()).collect());
        }
        let chars: Vec<char> = t.chars().collect();
        let mut i = 0usize;
        let mut out: Vec<String> = Vec::new();
        let skip_ws = |i: &mut usize| {
            while *i < chars.len() && chars[*i].is_whitespace() {
                *i += 1;
            }
        };
        skip_ws(&mut i);
        if i >= chars.len() || chars[i] != '[' {
            return Err("expected '['".to_string());
        }
        i += 1;
        skip_ws(&mut i);
        if i < chars.len() && chars[i] == ']' {
            return Ok(out);
        }
        loop {
            skip_ws(&mut i);
            if i >= chars.len() || chars[i] != '"' {
                return Err("expected string in args array".to_string());
            }
            i += 1;
            let mut cur = String::new();
            let mut closed = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                match c {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => {
                        if i >= chars.len() {
                            return Err("unterminated escape".to_string());
                        }
                        let e = chars[i];
                        i += 1;
                        match e {
                            '"' => cur.push('"'),
                            '\\' => cur.push('\\'),
                            '/' => cur.push('/'),
                            'n' => cur.push('\n'),
                            'r' => cur.push('\r'),
                            't' => cur.push('\t'),
                            'b' => cur.push('\u{0008}'),
                            'f' => cur.push('\u{000C}'),
                            'u' => {
                                if i + 4 > chars.len() {
                                    return Err("bad \\u escape".to_string());
                                }
                                let hex: String = chars[i..i + 4].iter().collect();
                                let v = u32::from_str_radix(&hex, 16)
                                    .map_err(|_| "bad \\u escape".to_string())?;
                                cur.push(char::from_u32(v).unwrap_or('\u{FFFD}'));
                                i += 4;
                            }
                            other => return Err(format!("bad escape \\{other}")),
                        }
                    }
                    c => cur.push(c),
                }
            }
            if !closed {
                return Err("unterminated string in args array".to_string());
            }
            out.push(cur);
            skip_ws(&mut i);
            if i < chars.len() && chars[i] == ',' {
                i += 1;
                continue;
            }
            if i < chars.len() && chars[i] == ']' {
                break;
            }
            return Err("expected ',' or ']' in args array".to_string());
        }
        Ok(out)
    }

    // --- dispatch --------------------------------------------------------------

    pub const CODE_OK: i32 = 0;
    pub const CODE_ERROR: i32 = 1;
    pub const CODE_USAGE: i32 = 2;
    pub const CODE_CANCELLED: i32 = 130;

    #[derive(Debug, Clone)]
    pub struct RunResult {
        pub job_id: i64,
        pub code: i32,
        /// JSON result string (never empty, never panics).
        pub json: String,
    }

    fn cancelled(flag: &AtomicBool) -> bool {
        is_cancelled(flag)
    }

    fn usage_err(tool: &str, msg: &str, sink: &mut dyn EventSink) -> RunResult {
        sink.on_log(msg);
        RunResult {
            job_id: 0,
            code: CODE_USAGE,
            json: err_json(CODE_USAGE, tool, msg),
        }
    }

    fn parse_csv(s: &str) -> Vec<String> {
        if s.trim().is_empty() {
            return Vec::new();
        }
        s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
    }

    /// Run a command given as an argv-style vector (`args[0]` = tool name).
    /// Registers a cancellable job, notifies `sink.on_start(job_id)` first
    /// (so another thread can call [`cancel_job`]), streams log lines and
    /// progress 0..100, and always returns a JSON result.
    pub fn run_args(args: Vec<String>, sink: &mut dyn EventSink) -> RunResult {
        let (job_id, flag) = register_job();
        let mut r = run_args_with_flag(args, sink, job_id, &flag);
        r.job_id = job_id;
        unregister_job(job_id);
        r
    }

    /// Convenience: parse `argsJson` then [`run_args`]. Parse failures are
    /// reported as JSON with code 2 instead of panicking.
    pub fn run_args_json(args_json: &str, sink: &mut dyn EventSink) -> RunResult {
        match parse_args_json(args_json) {
            Ok(args) => run_args(args, sink),
            Err(e) => RunResult {
                job_id: 0,
                code: CODE_USAGE,
                json: err_json(CODE_USAGE, "", &e),
            },
        }
    }

    fn run_args_with_flag(
        args: Vec<String>,
        sink: &mut dyn EventSink,
        job_id: i64,
        flag: &AtomicBool,
    ) -> RunResult {
        sink.on_start(job_id);
        sink.on_progress(0);
        if args.is_empty() {
            return usage_err("", "no command given", sink);
        }
        let tool = args[0].clone();
        if !is_tool(&tool) {
            let msg = format!("unknown command '{tool}'");
            sink.on_log(&msg);
            return RunResult { job_id, code: CODE_USAGE, json: err_json(CODE_USAGE, &tool, &msg) };
        }
        if cancelled(flag) {
            sink.on_log("cancelled");
            return RunResult { job_id, code: CODE_CANCELLED, json: err_json(CODE_CANCELLED, &tool, "cancelled") };
        }
        sink.on_progress(10);
        let a: Vec<String> = args[1..].to_vec();
        let mut r = dispatch_tool(&tool, &a, sink, flag);
        r.job_id = job_id;
        if r.code == CODE_OK {
            sink.on_progress(100);
        }
        r
    }

    fn done(tool: &str, code: i32, msg: String, sink: &mut dyn EventSink) -> RunResult {
        sink.on_log(&msg);
        RunResult {
            job_id: 0,
            code,
            json: if code == CODE_OK {
                ok_json(code, tool, &format!(",\"message\":\"{}\"", json_escape(&msg)))
            } else {
                err_json(code, tool, &msg)
            },
        }
    }

    fn dispatch_tool(
        tool: &str,
        a: &[String],
        sink: &mut dyn EventSink,
        flag: &AtomicBool,
    ) -> RunResult {
        macro_rules! cancelled_result {
            () => {
                if cancelled(flag) {
                    sink.on_log("cancelled");
                    return RunResult {
                        job_id: 0,
                        code: CODE_CANCELLED,
                        json: err_json(CODE_CANCELLED, tool, "cancelled"),
                    };
                }
            };
        }
        match tool {
            "gettype" => {
                if a.is_empty() {
                    return usage_err(tool, "usage: gettype <path>", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                match dna_core::gettype::gettype(Path::new(&a[0])) {
                    Ok(t) => {
                        sink.on_log(t);
                        RunResult {
                            job_id: 0,
                            code: CODE_OK,
                            json: format!(
                                "{{\"ok\":true,\"code\":0,\"tool\":\"gettype\",\"path\":\"{}\",\"type\":\"{}\"}}",
                                json_escape(&a[0]),
                                json_escape(t)
                            ),
                        }
                    }
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            "getsize" => {
                if a.is_empty() {
                    return usage_err(tool, "usage: getsize <path>", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                let size = dna_core::getsize::dir_size(Path::new(&a[0]));
                sink.on_log(&size.to_string());
                RunResult {
                    job_id: 0,
                    code: CODE_OK,
                    json: format!(
                        "{{\"ok\":true,\"code\":0,\"tool\":\"getsize\",\"path\":\"{}\",\"size\":{size}}}",
                        json_escape(&a[0])
                    ),
                }
            }
            "simg2img" => {
                if a.len() < 2 {
                    return usage_err(tool, "usage: simg2img <input>... <output>", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                let inputs: Vec<PathBuf> = a[..a.len() - 1].iter().map(PathBuf::from).collect();
                match dna_core::sparse::simg2img(&inputs, Path::new(&a[a.len() - 1])) {
                    Ok(()) => done(tool, CODE_OK, "ok".to_string(), sink),
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            "img2simg" => {
                if a.len() < 2 {
                    return usage_err(tool, "usage: img2simg <input> <output> [block_size] [hole]", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                let block_size: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(4096);
                let hole = a.get(3).map(|s| s == "1" || s == "true").unwrap_or(false);
                match dna_core::sparse::img2simg(Path::new(&a[0]), Path::new(&a[1]), block_size, hole) {
                    Ok(()) => done(tool, CODE_OK, "ok".to_string(), sink),
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            "sdat2img" => {
                if a.len() < 3 {
                    return usage_err(tool, "usage: sdat2img <transfer_list> <new_dat> <output>", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                match dna_core::sdat2img::sdat2img(Path::new(&a[0]), Path::new(&a[1]), Path::new(&a[2])) {
                    Ok(()) => done(tool, CODE_OK, "ok".to_string(), sink),
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            "fspatch" => {
                if a.len() < 2 {
                    return usage_err(tool, "usage: fspatch <dir> <fs_config>", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                match dna_core::fspatch::fspatch(Path::new(&a[0]), Path::new(&a[1])) {
                    Ok(n) => {
                        let msg = format!("patched {n} entries");
                        sink.on_log(&msg);
                        RunResult {
                            job_id: 0,
                            code: CODE_OK,
                            json: format!(
                                "{{\"ok\":true,\"code\":0,\"tool\":\"fspatch\",\"count\":{n}}}"
                            ),
                        }
                    }
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            "extract" => {
                if a.len() < 2 {
                    return usage_err(tool, "usage: extract <image> <out_dir> [format]", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                let fmt = a.get(2).filter(|s| !s.is_empty() && *s != "auto").map(|s| s.as_str());
                match dna_core::extract::extract(Path::new(&a[0]), Path::new(&a[1]), fmt) {
                    Ok(f) => RunResult {
                        job_id: 0,
                        code: CODE_OK,
                        json: format!(
                            "{{\"ok\":true,\"code\":0,\"tool\":\"extract\",\"format\":\"{}\"}}",
                            json_escape(&f)
                        ),
                    },
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            "lpunpack" => {
                if a.len() < 2 {
                    return usage_err(tool, "usage: lpunpack <super_img> <out_dir> [slot] [partitions_csv]", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                let slot: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                let partitions: Vec<String> = a.get(3).map(|s| parse_csv(s)).unwrap_or_default();
                let extra: [PathBuf; 0] = [];
                match dna_core::lp::unpack::unpack(Path::new(&a[0]), &extra, Path::new(&a[1]), &partitions, slot) {
                    Ok(names) => {
                        let msg = format!("unpacked {} partitions", names.len());
                        sink.on_log(&msg);
                        RunResult {
                            job_id: 0,
                            code: CODE_OK,
                            json: format!(
                                "{{\"ok\":true,\"code\":0,\"tool\":\"lpunpack\",\"count\":{},\"message\":\"{}\"}}",
                                names.len(),
                                json_escape(&msg)
                            ),
                        }
                    }
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            "payload" => {
                if a.is_empty() {
                    return usage_err(tool, "usage: payload <payload_path> [out_dir] [threads]", sink);
                }
                sink.on_progress(50);
                cancelled_result!();
                if a.len() < 2 {
                    // Info-only form.
                    return match dna_core::payload::open_info(Path::new(&a[0])) {
                        Ok(info) => {
                            let mut parts = String::new();
                            for (i, p) in info.partitions.iter().enumerate() {
                                if i > 0 {
                                    parts.push(',');
                                }
                                parts.push_str(&format!(
                                    "{{\"name\":\"{}\",\"size\":{},\"ops\":{}}}",
                                    json_escape(&p.name),
                                    p.size,
                                    p.ops
                                ));
                            }
                            RunResult {
                                job_id: 0,
                                code: CODE_OK,
                                json: format!(
                                    "{{\"ok\":true,\"code\":0,\"tool\":\"payload\",\"version\":{},\"blockSize\":{},\"partitions\":[{parts}]}}",
                                    info.version, info.block_size
                                ),
                            }
                        }
                        Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                    };
                }
                let threads: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(1).max(1);
                let opts = dna_core::payload::ExtractOptions {
                    out_dir: PathBuf::from(&a[1]),
                    partitions: Vec::new(),
                    threads,
                    verify: false,
                };
                match dna_core::payload::extract(Path::new(&a[0]), &opts, None) {
                    Ok(()) => done(tool, CODE_OK, "ok".to_string(), sink),
                    Err(e) => done(tool, CODE_ERROR, e.to_string(), sink),
                }
            }
            other => {
                // Recognised by the CLI (see cmds::dispatch) but not yet
                // wired through dna-core for in-process JNI execution.
                let msg = format!("tool '{other}' is not available via the JNI bridge yet");
                sink.on_log(&msg);
                RunResult {
                    job_id: 0,
                    code: CODE_ERROR,
                    json: format!(
                        "{{\"ok\":false,\"code\":{CODE_ERROR},\"tool\":\"{}\",\"error\":\"{}\",\"unsupported\":true}}",
                        json_escape(other),
                        json_escape(&msg)
                    ),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// JNI layer (thin adapter over `api`)
// ---------------------------------------------------------------------------

fn get_string(env: &mut JNIEnv, jstr: &JString) -> Result<String, String> {
    env.get_string(jstr).map(|s| s.into()).map_err(|e| e.to_string())
}

fn make_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn panic_json(name: &str) -> String {
    format!(
        "{{\"ok\":false,\"code\":1,\"tool\":\"{}\",\"error\":\"panic in {name}\"}}",
        api::json_escape(name)
    )
}

/// Forwards events to the Kotlin `ProgressCallback`. Method names tried,
/// in order: `onStart`/`onLog`/`onProgress`, then snake_case fallbacks.
/// Missing methods are ignored (exception cleared) so either Kotlin
/// naming convention works.
///
/// `'a` is the short borrow of `env` inside the JNI call; `'b` is the
/// JNI local-reference lifetime shared by `env` and the callback object.
/// Keeping them separate is what lets the sink be created and dropped
/// entirely within one JNI entry point.
struct JniSink<'a, 'b> {
    env: &'a mut JNIEnv<'b>,
    cb: JObject<'b>,
    has_cb: bool,
}

impl<'a, 'b> JniSink<'a, 'b> {
    fn call(&mut self, name: &str, sig: &str, args: &[JValue]) {
        if !self.has_cb {
            return;
        }
        if self.env.call_method(&self.cb, name, sig, args).is_err() {
            let _ = self.env.exception_clear();
        }
    }
}

impl api::EventSink for JniSink<'_, '_> {
    fn on_start(&mut self, job_id: i64) {
        if self.has_cb && self.env.call_method(&self.cb, "onStart", "(J)V", &[JValue::Long(job_id)]).is_err() {
            let _ = self.env.exception_clear();
            self.call("on_start", "(J)V", &[JValue::Long(job_id)]);
        }
    }
    fn on_log(&mut self, line: &str) {
        if !self.has_cb {
            return;
        }
        match self.env.new_string(line) {
            Ok(js) => {
                if self.env.call_method(&self.cb, "onLog", "(Ljava/lang/String;)V", &[JValue::Object(&js)]).is_err() {
                    let _ = self.env.exception_clear();
                    self.call("on_log", "(Ljava/lang/String;)V", &[JValue::Object(&js)]);
                }
            }
            Err(_) => {
                let _ = self.env.exception_clear();
            }
        }
    }
    fn on_progress(&mut self, percent: u8) {
        if self.has_cb && self.env.call_method(&self.cb, "onProgress", "(I)V", &[JValue::Int(i32::from(percent))]).is_err() {
            let _ = self.env.exception_clear();
            self.call("on_progress", "(I)V", &[JValue::Int(i32::from(percent))]);
        }
    }
}

#[no_mangle]
pub extern "system" fn JNI_OnLoad(_vm: jni::JavaVM, _reserved: *mut std::ffi::c_void) -> jint {
    JNI_VERSION_1_6
}

// com.dnaplus.core.Native.version(): String (JSON)
#[no_mangle]
pub extern "system" fn Java_com_dnaplus_core_Native_version(mut env: JNIEnv, _class: JClass) -> jstring {
    let s = catch_unwind(AssertUnwindSafe(|| api::version_json())).unwrap_or_else(|_| panic_json("version"));
    make_jstring(&mut env, &s)
}

// com.dnaplus.core.Native.listTools(): String (JSON array)
#[no_mangle]
pub extern "system" fn Java_com_dnaplus_core_Native_listTools(mut env: JNIEnv, _class: JClass) -> jstring {
    let s = catch_unwind(AssertUnwindSafe(|| api::list_tools_json())).unwrap_or_else(|_| panic_json("listTools"));
    make_jstring(&mut env, &s)
}

// com.dnaplus.core.Native.run(argsJson: String, callback: ProgressCallback): Int
// Returns the subcommand exit code (0 ok, 1 error, 2 usage, 130 cancelled).
// The job id is delivered via callback.onStart(jobId) for use with cancel().
#[no_mangle]
pub extern "system" fn Java_com_dnaplus_core_Native_run<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    args_json: JString<'local>,
    callback: JObject<'local>,
) -> jint {
    let has_cb = !callback.is_null();
    // Extract the argument string first so the catch_unwind closure only
    // captures the short-lived sink, not `env` itself.
    let args_s = match get_string(&mut env, &args_json) {
        Ok(s) => s,
        Err(e) => {
            let _ = api::err_json(api::CODE_USAGE, "", &e);
            return api::CODE_USAGE;
        }
    };
    let mut sink = JniSink { env: &mut env, cb: callback, has_cb };
    let result = catch_unwind(AssertUnwindSafe(|| api::run_args_json(&args_s, &mut sink)));
    // `sink` (and its borrow of `env`) ends here.
    drop(sink);
    match result {
        Ok(r) => r.code,
        Err(_) => api::CODE_ERROR,
    }
}

// com.dnaplus.core.Native.cancel(jobId: Long): Boolean
#[no_mangle]
pub extern "system" fn Java_com_dnaplus_core_Native_cancel(
    _env: JNIEnv,
    _class: JClass,
    job_id: jlong,
) -> jboolean {
    let ok = catch_unwind(AssertUnwindSafe(|| api::cancel_job(job_id))).unwrap_or(false);
    ok as jboolean
}

// com.dnaplus.core.Native.detectType(path: String): String (JSON)
#[no_mangle]
pub extern "system" fn Java_com_dnaplus_core_Native_detectType(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    let s = catch_unwind(AssertUnwindSafe(|| match get_string(&mut env, &path) {
        Ok(p) => api::detect_type_json(&p),
        Err(e) => format!("{{\"ok\":false,\"error\":\"{}\"}}", api::json_escape(&e)),
    }))
    .unwrap_or_else(|_| panic_json("detectType"));
    make_jstring(&mut env, &s)
}

// --- Legacy surface (com.dna.plus.core.DnaNative), kept for existing app code ---

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_version(mut env: JNIEnv, _class: JClass) -> jstring {
    let s = catch_unwind(AssertUnwindSafe(|| api::version_string().to_string()))
        .unwrap_or_else(|_| "error: panic in version".to_string());
    make_jstring(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_getType(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    let s = catch_unwind(AssertUnwindSafe(|| match get_string(&mut env, &path) {
        Ok(p) => match dna_core::gettype::gettype(Path::new(&p)) {
            Ok(t) => t.to_string(),
            Err(e) => format!("error: {e}"),
        },
        Err(e) => format!("error: {e}"),
    }))
    .unwrap_or_else(|_| "error: panic in getType".to_string());
    make_jstring(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_getSize(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jlong {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jlong, String> {
        let p = get_string(&mut env, &path)?;
        Ok(i64::try_from(dna_core::getsize::dir_size(Path::new(&p))).unwrap_or(i64::MAX))
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            let _ = env.throw_new("java/io/IOException", e);
            -1
        }
        Err(_) => {
            let _ = env.throw_new("java/io/IOException", "error: panic in getSize");
            -1
        }
    }
}

// ---------------------------------------------------------------------------
// Tests (pure-Rust layer; no JNI involved)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::api::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct VecSink {
        logs: Arc<Mutex<Vec<String>>>,
        progress: Arc<Mutex<Vec<u8>>>,
        started: Arc<Mutex<Vec<i64>>>,
    }
    impl EventSink for VecSink {
        fn on_start(&mut self, id: i64) {
            self.started.lock().unwrap().push(id);
        }
        fn on_log(&mut self, line: &str) {
            self.logs.lock().unwrap().push(line.to_string());
        }
        fn on_progress(&mut self, p: u8) {
            self.progress.lock().unwrap().push(p);
        }
    }

    fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        // Persist into std temp dir (the TempDir above is dropped and
        // would delete `path`); tests clean up the returned file.
        let persist = std::env::temp_dir().join(format!("dna-jni-test-{}-{name}", std::process::id()));
        std::fs::write(&persist, bytes).unwrap();
        persist
    }

    #[test]
    fn version_json_shape() {
        let v = version_json();
        assert!(v.contains("\"name\":\"DNA+\""), "{v}");
        assert!(v.contains(&format!("\"version\":\"{}\"", version_string())), "{v}");
    }

    #[test]
    fn list_tools_json_shape_and_sync() {
        let j = list_tools_json();
        assert!(j.starts_with('[') && j.ends_with(']'));
        for t in TOOLS {
            assert!(j.contains(&format!("\"name\":\"{}\"", t.name)), "missing {} in {j}", t.name);
        }
        assert!(is_tool("gettype") && is_tool("simg2img") && is_tool("zstd"));
        assert!(!is_tool("nope"));
        assert!(tool_available("gettype"));
    }

    #[test]
    fn parse_args_json_basic_and_escapes() {
        assert_eq!(parse_args_json(r#"["gettype","/a b"]"#).unwrap(), vec!["gettype", "/a b"]);
        assert_eq!(parse_args_json(r#" [ "simg2img" , "x\ty" ] "#).unwrap(), vec!["simg2img", "x\ty"]);
        assert_eq!(parse_args_json("[]").unwrap(), Vec::<String>::new());
        assert_eq!(parse_args_json("").unwrap(), Vec::<String>::new());
        assert!(parse_args_json(r#"["unterminated"#).is_err());
        assert!(parse_args_json(r#"[123]"#).is_err());
        // whitespace fallback
        assert_eq!(parse_args_json("gettype /p").unwrap(), vec!["gettype", "/p"]);
        let windows_path = r"C:\Users\runneradmin\AppData\Local\Temp\img.bin";
        let windows_json = format!(r#"["getsize","{}"]"#, json_escape(windows_path));
        assert_eq!(
            parse_args_json(&windows_json).unwrap(),
            vec!["getsize".to_string(), windows_path.to_string()]
        );
    }

    #[test]
    fn detect_type_json_shape() {
        let p = temp_file("sample.bin", b"\x89PNG\r\n\x1a\nhello");
        let j = detect_type_json(p.to_str().unwrap());
        assert!(j.contains("\"ok\":true"), "{j}");
        assert!(j.contains("\"type\":"), "{j}");
        assert!(j.contains("\"size\":13"), "{j}");
        let _ = std::fs::remove_file(&p);

        let bad = detect_type_json("/nonexistent/definitely/missing.bin");
        assert!(bad.contains("\"ok\":false"), "{bad}");
    }

    #[test]
    fn dispatch_gettype_and_getsize() {
        let p = temp_file("img.bin", b"\x89PNG\r\n\x1a\nhello");
        let mut sink = VecSink::default();
        let r = run_args(vec!["gettype".into(), p.to_str().unwrap().into()], &mut sink);
        assert_eq!(r.code, 0, "{}", r.json);
        assert!(r.json.contains("\"ok\":true") && r.json.contains("\"type\":"), "{}", r.json);
        assert!(r.job_id > 0);
        assert_eq!(sink.progress.lock().unwrap().last().copied(), Some(100));

        let mut sink = VecSink::default();
        let r = run_args(vec!["getsize".into(), p.to_str().unwrap().into()], &mut sink);
        assert_eq!(r.code, 0, "{}", r.json);
        assert!(r.json.contains("\"size\":"), "{}", r.json);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn dispatch_unknown_and_usage_errors_are_json_not_panic() {
        let mut sink = VecSink::default();
        let r = run_args(vec!["no-such-tool".into()], &mut sink);
        assert_eq!(r.code, CODE_USAGE);
        assert!(r.json.contains("\"ok\":false"), "{}", r.json);

        let mut sink = VecSink::default();
        let r = run_args(vec!["gettype".into()], &mut sink);
        assert_eq!(r.code, CODE_USAGE);
        assert!(r.json.contains("usage:"), "{}", r.json);

        let mut sink = VecSink::default();
        let r = run_args(vec![], &mut sink);
        assert_eq!(r.code, CODE_USAGE);

        let mut sink = VecSink::default();
        let r = run_args_json("{not json", &mut sink);
        assert_eq!(r.code, CODE_USAGE);
        assert!(r.json.contains("\"ok\":false"));
    }

    #[test]
    fn dispatch_via_json_string() {
        let p = temp_file("img2.bin", b"hello");
        let mut sink = VecSink::default();
        let arg = format!(r#"["getsize","{}"]"#, json_escape(p.to_str().unwrap()));
        let r = run_args_json(&arg, &mut sink);
        assert_eq!(r.code, 0, "{}", r.json);
        assert_eq!(sink.started.lock().unwrap().len(), 1);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn recognized_but_unavailable_tool_reports_unsupported() {
        let mut sink = VecSink::default();
        let r = run_args(vec!["zstd".into()], &mut sink);
        assert_eq!(r.code, CODE_ERROR);
        assert!(r.json.contains("\"unsupported\":true"), "{}", r.json);
    }

    #[test]
    fn cancel_registered_job() {
        let (id, flag) = register_job();
        assert!(id > 0);
        assert!(!is_cancelled(&flag));
        assert!(cancel_job(id));
        assert!(is_cancelled(&flag));
        unregister_job(id);
        assert!(!cancel_job(id), "job should be gone after unregister");
        assert!(!cancel_job(i64::MAX));
    }

    #[test]
    fn cancel_from_another_thread_via_on_start() {
        // Simulate Kotlin calling cancel(jobId) from a UI thread while a
        // job runs: on_start hands the id to another thread, which cancels.
        struct CancellingSink;
        impl EventSink for CancellingSink {
            fn on_start(&mut self, job_id: i64) {
                let id = job_id;
                std::thread::spawn(move || {
                    let _ = cancel_job(id);
                })
                .join()
                .unwrap();
            }
        }
        let p = temp_file("img3.bin", b"hello");
        let mut sink = CancellingSink;
        let r = run_args(vec!["getsize".into(), p.to_str().unwrap().into()], &mut sink);
        // Cancellation is cooperative and racy vs. this tiny job, but the
        // registry must be cleaned up either way.
        assert!(!cancel_job(r.job_id), "job {} should be unregistered", r.job_id);
        let _ = std::fs::remove_file(&p);
    }
}
