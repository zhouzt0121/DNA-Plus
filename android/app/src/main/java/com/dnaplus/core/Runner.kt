package com.dnaplus.core

import android.content.Context
import java.io.File
import java.util.concurrent.TimeUnit

/**
 * Runs the bundled `dna` CLI (shipped as lib/arm64-v8a/libdna.so so Android extracts it as an
 * executable). Non-Root mode runs it as the app user; Root mode runs it through `su`.
 */
class Runner(private val context: Context) {
    val binary: File get() = File(context.applicationInfo.nativeLibraryDir, "libdna.so")
    val binaryPresent: Boolean get() = binary.exists()

    @Volatile private var current: Process? = null

    /** Splits an argument line, honouring "double" and 'single' quotes. */
    fun split(line: String): List<String> {
        val out = mutableListOf<String>()
        val cur = StringBuilder()
        var quote: Char? = null
        var has = false
        for (c in line) {
            when {
                quote != null && c == quote -> quote = null
                quote != null -> cur.append(c)
                c == '"' || c == '\'' -> { quote = c; has = true }
                c.isWhitespace() -> { if (cur.isNotEmpty() || has) out += cur.toString(); cur.clear(); has = false }
                else -> cur.append(c)
            }
        }
        if (cur.isNotEmpty() || has) out += cur.toString()
        return out
    }

    private fun shellQuote(s: String) = "'" + s.replace("'", "'\\''") + "'"

    /** Blocking. Streams every output line to [onLine]; returns the exit code. */
    fun run(tool: String, args: List<String>, root: Boolean, onLine: (String) -> Unit): Int {
        val cmd = listOf(binary.absolutePath, tool) + args
        val pb = if (root) ProcessBuilder("su", "-c", cmd.joinToString(" ") { shellQuote(it) })
        else ProcessBuilder(cmd)
        pb.redirectErrorStream(true)
        pb.environment()["RUST_BACKTRACE"] = "1"
        onLine("$ dna $tool ${args.joinToString(" ")}")
        val p = try { pb.start() } catch (e: Exception) {
            onLine("启动失败: ${e.message}"); return -1
        }
        current = p
        p.inputStream.bufferedReader().useLines { lines -> lines.forEach(onLine) }
        val code = p.waitFor()
        current = null
        return code
    }

    fun cancel() { current?.destroy() }

    /** Runs a plain shell command as root and returns its output, or null when su is unavailable. */
    fun su(command: String, timeoutSec: Long = 8): String? = try {
        val p = ProcessBuilder("su", "-c", command).redirectErrorStream(true).start()
        val out = p.inputStream.bufferedReader().readText()
        if (!p.waitFor(timeoutSec, TimeUnit.SECONDS)) { p.destroy(); null }
        else if (p.exitValue() == 0) out else null
    } catch (_: Exception) {
        null
    }

    fun hasRoot(): Boolean = su("id")?.contains("uid=0") == true

    companion object {
        private val percent = Regex("""(\d{1,3}(?:\.\d+)?)\s*%""")
        fun parsePercent(line: String): Int? =
            percent.findAll(line).lastOrNull()?.groupValues?.get(1)?.toFloatOrNull()?.toInt()?.coerceIn(0, 100)
    }
}
