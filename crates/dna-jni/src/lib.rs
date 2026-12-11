use jni::objects::{JClass, JString};
use jni::sys::jstring;
use jni::JNIEnv;

#[no_mangle]
pub extern "system" fn Java_com_dna_plus_core_DnaNative_getType(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    let result: String = match env.get_string(&path) {
        Ok(java_str) => {
            let input: String = java_str.into();
            match dna_core::gettype::gettype(std::path::Path::new(&input)) {
                Ok(name) => name.to_string(),
                Err(e) => format!("error: {}", e),
            }
        }
        Err(e) => format!("error: {}", e),
    };
    match env.new_string(&result) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}
