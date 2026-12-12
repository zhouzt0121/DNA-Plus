package com.dnaplus.core

/** Callback for [Native.run]; matches crates/dna-jni. */
interface ProgressCallback {
    fun onStart(jobId: Long)
    fun onLog(line: String)
    fun onProgress(percent: Int)
}

/** Bridge to libdna_jni.so. Every call is guarded so a missing library never crashes the app. */
object Native {
    val loaded: Boolean = try {
        System.loadLibrary("dna_jni"); true
    } catch (_: Throwable) {
        false
    }

    @JvmStatic external fun version(): String
    @JvmStatic external fun listTools(): String
    @JvmStatic external fun run(argsJson: String, callback: ProgressCallback?): Int
    @JvmStatic external fun cancel(jobId: Long): Boolean
    @JvmStatic external fun detectType(path: String): String

    fun versionOrNull(): String? = if (!loaded) null else runCatching { version() }.getOrNull()
}
