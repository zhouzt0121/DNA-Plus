use std::path::{Path, PathBuf};
use std::panic::{catch_unwind, AssertUnwindSafe};

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_VERSION_1_6};
use jni::{JNIEnv, JavaVM};

fn get_string(env: &mut JNIEnv, jstr: &JString) -> Result<String, String> {
    env.get_string(jstr)
        .map(|s| s.into())
        .map_err(|e| e.to_string())
}

fn make_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn throw_io(env: &mut JNIEnv, msg: &str) {
    let _ = env.throw_new("java/io/IOException", msg);
}

fn parse_csv(s: &str) -> Vec<String> {
    if s.trim().is_empty() {
        return Vec::new();
    }
    s.split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn panic_msg(name: &str) -> String {
    format!("error: panic in {name}")
}

#[no_mangle]
pub extern "system" fn JNI_OnLoad(_vm: JavaVM, _reserved: *mut std::ffi::c_void) -> jint {
    JNI_VERSION_1_6
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_getType(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| -> String {
        match get_string(&mut env, &path) {
            Ok(p) => match dna_core::gettype::gettype(Path::new(&p)) {
                Ok(t) => t.to_string(),
                Err(e) => format!("error: {e}"),
            },
            Err(e) => format!("error: {e}"),
        }
    }));
    let s = match result {
        Ok(s) => s,
        Err(_) => panic_msg("getType"),
    };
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
        let size = dna_core::getsize::dir_size(Path::new(&p));
        Ok(i64::try_from(size).unwrap_or(i64::MAX))
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw_io(&mut env, &e);
            -1
        }
        Err(_) => {
            throw_io(&mut env, &panic_msg("getSize"));
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_simg2img(
    mut env: JNIEnv,
    _class: JClass,
    input: JString,
    output: JString,
) -> jint {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jint, String> {
        let inp = get_string(&mut env, &input)?;
        let out = get_string(&mut env, &output)?;
        let inputs = [PathBuf::from(inp)];
        dna_core::sparse::simg2img(&inputs, Path::new(&out))
            .map(|_| 0)
            .map_err(|e| e.to_string())
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw_io(&mut env, &e);
            -1
        }
        Err(_) => {
            throw_io(&mut env, &panic_msg("simg2img"));
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_img2simg(
    mut env: JNIEnv,
    _class: JClass,
    input: JString,
    output: JString,
    block_size: jint,
    hole: jboolean,
) -> jint {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jint, String> {
        if block_size <= 0 {
            return Err(format!("invalid block size: {block_size}"));
        }
        let inp = get_string(&mut env, &input)?;
        let out = get_string(&mut env, &output)?;
        dna_core::sparse::img2simg(
            Path::new(&inp),
            Path::new(&out),
            block_size as u32,
            hole != 0,
        )
        .map(|_| 0)
        .map_err(|e| e.to_string())
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw_io(&mut env, &e);
            -1
        }
        Err(_) => {
            throw_io(&mut env, &panic_msg("img2simg"));
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_sdat2img(
    mut env: JNIEnv,
    _class: JClass,
    transfer_list: JString,
    new_dat: JString,
    output: JString,
) -> jint {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jint, String> {
        let tl = get_string(&mut env, &transfer_list)?;
        let nd = get_string(&mut env, &new_dat)?;
        let out = get_string(&mut env, &output)?;
        dna_core::sdat2img::sdat2img(Path::new(&tl), Path::new(&nd), Path::new(&out))
            .map(|_| 0)
            .map_err(|e| e.to_string())
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw_io(&mut env, &e);
            -1
        }
        Err(_) => {
            throw_io(&mut env, &panic_msg("sdat2img"));
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_lpList(
    mut env: JNIEnv,
    _class: JClass,
    super_img: JString,
    slot: jint,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| -> String {
        let p = match get_string(&mut env, &super_img) {
            Ok(p) => p,
            Err(e) => return format!("error: {e}"),
        };
        let slot_u = if slot < 0 { 0u32 } else { slot as u32 };
        match dna_core::lp::unpack::list(Path::new(&p), slot_u) {
            Ok(items) => {
                let mut out = String::from("[");
                for (i, (name, size)) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&format!(
                        "{{\"name\":\"{}\",\"size\":{}}}",
                        json_escape(name),
                        size
                    ));
                }
                out.push(']');
                out
            }
            Err(e) => format!("error: {e}"),
        }
    }));
    let s = match result {
        Ok(s) => s,
        Err(_) => panic_msg("lpList"),
    };
    make_jstring(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_lpUnpack(
    mut env: JNIEnv,
    _class: JClass,
    super_img: JString,
    out_dir: JString,
    partitions_csv: JString,
    slot: jint,
) -> jint {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jint, String> {
        let img = get_string(&mut env, &super_img)?;
        let out = get_string(&mut env, &out_dir)?;
        let csv = get_string(&mut env, &partitions_csv)?;
        let partitions = parse_csv(&csv);
        let slot_u = if slot < 0 { 0u32 } else { slot as u32 };
        let extra_images: [PathBuf; 0] = [];
        dna_core::lp::unpack::unpack(
            Path::new(&img),
            &extra_images,
            Path::new(&out),
            &partitions,
            slot_u,
        )
        .map(|_| 0)
        .map_err(|e| e.to_string())
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw_io(&mut env, &e);
            -1
        }
        Err(_) => {
            throw_io(&mut env, &panic_msg("lpUnpack"));
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_payloadInfo(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| -> String {
        let p = match get_string(&mut env, &path) {
            Ok(p) => p,
            Err(e) => return format!("error: {e}"),
        };
        match dna_core::payload::open_info(Path::new(&p)) {
            Ok(info) => {
                let mut out = format!(
                    "{{\"version\":{},\"blockSize\":{},\"partitions\":[",
                    info.version, info.block_size
                );
                for (i, part) in info.partitions.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&format!(
                        "{{\"name\":\"{}\",\"size\":{},\"ops\":{}}}",
                        json_escape(&part.name),
                        part.size,
                        part.ops
                    ));
                }
                out.push_str("]}");
                out
            }
            Err(e) => format!("error: {e}"),
        }
    }));
    let s = match result {
        Ok(s) => s,
        Err(_) => panic_msg("payloadInfo"),
    };
    make_jstring(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_payloadExtract(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    out_dir: JString,
    partitions_csv: JString,
    threads: jint,
) -> jint {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jint, String> {
        let p = get_string(&mut env, &path)?;
        let out = get_string(&mut env, &out_dir)?;
        let csv = get_string(&mut env, &partitions_csv)?;
        let threads_usize = if threads <= 0 {
            1usize
        } else {
            threads as usize
        };
        let opts = dna_core::payload::ExtractOptions {
            out_dir: PathBuf::from(out),
            partitions: parse_csv(&csv),
            threads: threads_usize,
            verify: false,
        };
        dna_core::payload::extract(Path::new(&p), &opts, None)
            .map(|_| 0)
            .map_err(|e| e.to_string())
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw_io(&mut env, &e);
            -1
        }
        Err(_) => {
            throw_io(&mut env, &panic_msg("payloadExtract"));
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_extract(
    mut env: JNIEnv,
    _class: JClass,
    image: JString,
    out_dir: JString,
    format: JString,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| -> String {
        let img = match get_string(&mut env, &image) {
            Ok(v) => v,
            Err(e) => return format!("error: {e}"),
        };
        let out = match get_string(&mut env, &out_dir) {
            Ok(v) => v,
            Err(e) => return format!("error: {e}"),
        };
        let fmt = match get_string(&mut env, &format) {
            Ok(v) => v,
            Err(e) => return format!("error: {e}"),
        };
        let fmt_opt = if fmt.is_empty() || fmt == "auto" {
            None
        } else {
            Some(fmt.as_str())
        };
        match dna_core::extract::extract(Path::new(&img), Path::new(&out), fmt_opt) {
            Ok(f) => f,
            Err(e) => format!("error: {e}"),
        }
    }));
    let s = match result {
        Ok(s) => s,
        Err(_) => panic_msg("extract"),
    };
    make_jstring(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_fspatch(
    mut env: JNIEnv,
    _class: JClass,
    dir: JString,
    fs_config: JString,
) -> jint {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jint, String> {
        let d = get_string(&mut env, &dir)?;
        let cfg = get_string(&mut env, &fs_config)?;
        dna_core::fspatch::fspatch(Path::new(&d), Path::new(&cfg))
            .map(|n| i32::try_from(n).unwrap_or(i32::MAX))
            .map_err(|e| e.to_string())
    }));
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            throw_io(&mut env, &e);
            -1
        }
        Err(_) => {
            throw_io(&mut env, &panic_msg("fspatch"));
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_version(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }));
    let s = match result {
        Ok(s) => s,
        Err(_) => panic_msg("version"),
    };
    make_jstring(&mut env, &s)
}
