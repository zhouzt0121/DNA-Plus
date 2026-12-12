package com.dnaplus.core

import android.content.Context

/**
 * Projects follow the original DNA layout:
 *  - PRO (project files, images, out/): /storage/emulated/0/DNA/DNA_<name>/
 *  - DRO (unpacked trees + config/):   /data/DNA/DNA_<name>/ in Root mode,
 *                                       <app files>/DNA/DNA_<name>/ in non-Root mode.
 */
class Projects(private val context: Context) {
    private val sp = context.getSharedPreferences("projects", Context.MODE_PRIVATE)

    var current: String?
        get() = sp.getString("current", null)
        set(v) = sp.edit().putString("current", v).apply()

    /** Path shown to the user. */
    fun pro(name: String) = "$EXTERNAL_ROOT/$name"
    /** Path the shell uses: su sees internal storage reliably only as /data/media/0. */
    fun proReal(name: String, root: Boolean) = if (root) "$ROOT_REAL/$name" else pro(name)
    fun dro(name: String, root: Boolean) =
        if (root) "/data/DNA/$name" else "${context.filesDir.absolutePath}/DNA/$name"

    fun list(sh: Shell): List<String> = sh.list(if (sh.root) ROOT_REAL else EXTERNAL_ROOT, dirs = true).filter { it.startsWith("DNA_") }

    /** Returns the created folder name, or an error message. */
    fun create(sh: Shell, raw: String): Result<String> {
        val base = raw.trim().removePrefix("DNA_")
        if (base.isEmpty() || !NAME.matches(base)) return Result.failure(IllegalArgumentException("工程名只能包含字母、数字、下划线、点和横线"))
        val name = "DNA_$base"
        if (sh.isDir(proReal(name, sh.root))) return Result.failure(IllegalArgumentException("$name 已存在"))
        if (!sh.mkdirs("${proReal(name, sh.root)}/out") || !sh.mkdirs(dro(name, sh.root)))
            return Result.failure(IllegalStateException("无法创建目录，请检查存储权限"))
        val top = if (sh.root) ROOT_REAL else EXTERNAL_ROOT
        // Keep MediaProvider from scanning ROM images; give files back to media_rw in Root mode.
        sh.ok("touch ${Shell.q("$top/.nomedia")}" + if (sh.root) " && chown -R media_rw:media_rw ${Shell.q(top)}" else "")
        return Result.success(name)
    }

    fun delete(sh: Shell, name: String): Boolean {
        if (!name.startsWith("DNA_") || name.contains('/') || name.length <= 4) return false
        val a = sh.rm(proReal(name, sh.root))
        sh.rm(dro(name, true).takeIf { sh.root } ?: dro(name, false))
        if (current == name) current = null
        return a
    }

    companion object {
        const val EXTERNAL_ROOT = "/storage/emulated/0/DNA"
        const val ROOT_REAL = "/data/media/0/DNA"
        private val NAME = Regex("[A-Za-z0-9_.\\-]+")
    }
}
