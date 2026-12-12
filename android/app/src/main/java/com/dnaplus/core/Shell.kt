package com.dnaplus.core

import java.io.File
import java.util.concurrent.TimeUnit

/**
 * Runs shell commands either as the app user (`sh -c`) or as root (`su -c`).
 * The bundled `dna` CLI ships as lib/arm64-v8a/libdna.so and is called by absolute path.
 */
class Shell(val dnaPath: String, var root: Boolean) {
    @Volatile private var current: Process? = null

    val dna: String get() = q(dnaPath)

    private fun builder(cmd: String) =
        (if (root) ProcessBuilder("su", "-c", cmd) else ProcessBuilder("sh", "-c", cmd)).redirectErrorStream(true)

    /** Runs [cmd], streaming every output line to [onLine]. Returns the exit code. */
    fun run(cmd: String, onLine: (String) -> Unit): Int {
        val p = try { builder(cmd).start() } catch (e: Exception) { onLine("启动失败: ${e.message}"); return -1 }
        current = p
        p.inputStream.bufferedReader().useLines { it.forEach(onLine) }
        val code = p.waitFor()
        current = null
        return code
    }

    /** Runs [cmd] and returns its whole output, or null on failure / timeout. */
    fun out(cmd: String, timeoutSec: Long = 30): String? = try {
        val p = builder(cmd).start()
        val text = p.inputStream.bufferedReader().readText()
        if (!p.waitFor(timeoutSec, TimeUnit.SECONDS)) { p.destroy(); null }
        else if (p.exitValue() == 0) text else null
    } catch (_: Exception) { null }

    fun ok(cmd: String): Boolean = out(cmd) != null

    fun exists(path: String) = ok("[ -e ${q(path)} ]")
    fun isDir(path: String) = ok("[ -d ${q(path)} ]")
    fun rm(path: String) = ok("rm -rf ${q(path)}")
    fun mkdirs(path: String) = ok("mkdir -p ${q(path)}")
    fun size(path: String): Long = out("stat -c %s ${q(path)}")?.trim()?.toLongOrNull() ?: 0L

    /** Entries of [dir]: files (dirs=false) or sub-directories (dirs=true), sorted by name. */
    fun list(dir: String, dirs: Boolean): List<String> {
        val text = out("ls -p ${q(dir)}") ?: return emptyList()
        return text.lines().map { it.trim() }.filter { it.isNotEmpty() }
            .filter { it.endsWith("/") == dirs }.map { it.removeSuffix("/") }.sorted()
    }

    fun cancel() { current?.destroy() }

    companion object {
        fun q(s: String) = "'" + s.replace("'", "'\\''") + "'"

        fun hasRoot(): Boolean = try {
            val p = ProcessBuilder("su", "-c", "id").redirectErrorStream(true).start()
            val t = p.inputStream.bufferedReader().readText()
            p.waitFor(8, TimeUnit.SECONDS) && t.contains("uid=0")
        } catch (_: Exception) { false }

        fun dnaBinary(nativeLibDir: String) = File(nativeLibDir, "libdna.so").absolutePath
    }
}
