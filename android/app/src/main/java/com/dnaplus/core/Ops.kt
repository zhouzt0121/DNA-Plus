package com.dnaplus.core

import com.dnaplus.core.Shell.Companion.q
import kotlin.math.ceil

/** Option set for 合成img (mirrors the original DNA dna.xml params). */
data class MkImgOptions(
    val erofs: Boolean = false,
    val readOnly: Boolean = false,      // ext4: ro shares duplicate blocks
    val originalSize: Boolean = false,  // ext4: use original image size instead of auto
    val resize: Boolean = false,        // ext4: resize2fs -M after packing
    val compress: String = "lz4hc",     // erofs
    val level: Int = 8,                 // erofs
    val sparse: Boolean = false,
    val zstd: Boolean = false,
    val zstdLevel: Int = 3,
)

data class MkSuperOptions(
    val type: String = "AB",            // A, AB, VAB
    val sizeGb: Double = 8.5,
    val group: String = "qti_dynamic_partitions",
    val sparse: Boolean = false,
    val zstd: Boolean = false,
    val zstdLevel: Int = 3,
)

/**
 * Project operations. Logic follows the original DNA `dna.sh`, but argument lines target the
 * DNA+ Rust CLI. Every partition name works (system, mi_ext, my_product, my_bigball, …):
 * lists come from what is actually in the project, never from a fixed whitelist.
 */
class Ops(val sh: Shell, private val pro: String, private val dro: String, private val log: (String) -> Unit) {
    private val out = "$pro/out"
    private val dna = sh.dna

    private fun exec(cmd: String): Boolean = sh.run(cmd, log) == 0

    fun ensureOut() { sh.mkdirs(out); sh.mkdirs(dro) }

    // ---------- listings ----------

    fun images(): List<String> = sh.list(pro, false).filter { it.endsWith(".img") }
    fun gettype(path: String): String = sh.out("$dna gettype ${q(path)}")?.trim()?.lines()?.firstOrNull().orEmpty()
    fun imagesWithType(): List<Pair<String, String>> = images().map { it to gettype("$pro/$it") }
    fun dats(): List<String> = sh.list(pro, false).filter { it.endsWith(".new.dat") || it.endsWith(".new.dat.br") }
    fun payloads(): List<String> = sh.list(pro, false).filter { it.endsWith(".bin") || it.endsWith(".zip") }
    fun unpackedDirs(): List<String> = sh.list(dro, true).filter { it != "config" }
    fun hasSuper() = sh.exists("$pro/super.img")

    /** Partitions inside super.img as "name" to "label" (from `dna lpunpack --list`). */
    fun superPartitions(): List<Pair<String, String>> =
        sh.out("$dna lpunpack --list ${q("$pro/super.img")}")?.lines()?.mapNotNull { l ->
            val p = l.trim().split('|')
            if (p.size == 2 && p[0].isNotBlank()) p[0] to p[1] else null
        } ?: emptyList()

    /** Partitions inside a payload as "name" to "label" (from `dna payload -l`). */
    fun payloadPartitions(file: String): List<Pair<String, String>> =
        sh.out("$dna payload -l ${q("$pro/$file")}", 120)?.lines()?.drop(2)?.mapNotNull { l ->
            val p = l.trim().split(Regex("\\s+"))
            if (p.size >= 2) p[0] to "${p[0]} (${human(p[1].toLongOrNull() ?: 0)})" else null
        } ?: emptyList()

    // ---------- 分解 ----------

    fun payload(file: String, parts: List<String>, del: Boolean) {
        log("> 正在提取：$file")
        val p = if (parts.isEmpty()) "" else "-p ${q(parts.joinToString(","))} "
        if (exec("$dna payload ${p}-o ${q(pro)} ${q("$pro/$file")}")) {
            log("> 提取完成，文件位于：$pro")
            if (del) { log("> 正在删除：$file"); sh.rm("$pro/$file") }
        } else log("> 提取失败！请将 log 发送开发者修复！")
    }

    fun extract(images: List<String>, del: Boolean) {
        for (i in images) {
            val info = gettype("$pro/$i")
            if (info !in EXTRACTABLE) { log("> 跳过：$i <$info>"); continue }
            log("> 开始分解：$i <$info>")
            val ok = exec("$dna extract -i ${q("$pro/$i")} -o ${q(dro)} -t $info")
            val dir = "$dro/${i.removeSuffix(".img")}"
            val empty = sh.isDir(dir) && sh.out("ls -A ${q(dir)} | head -n 1").isNullOrBlank()
            if (ok && empty) log("> 分解结果为空！该镜像格式暂不支持，请将 log 发送开发者修复！")
            else if (ok && sh.exists(dir)) {
                log("> 分解完成，文件位于：$dro")
                if (del) { log("> 正在删除：$i"); sh.rm("$pro/$i") }
            } else log("> 分解失败！请将 log 发送开发者修复！")
        }
    }

    fun datBr(dats: List<String>, del: Boolean) {
        for (i in dats) {
            val name = i.substringBefore('.')
            val tl = "$pro/$name.transfer.list"
            if (!sh.exists(tl)) { log("> 未发现：$name.transfer.list"); continue }
            log("> 正在分解：$i")
            exec("$dna sdat2img ${q(tl)} ${q("$pro/$i")} ${q("$pro/$name.img")}")
            if (!sh.exists("$pro/$name.img")) { log("> 分解失败！请将 log 发送开发者修复！"); continue }
            if (del) {
                log("> 正在删除：$i")
                sh.ok("rm -rf ${q("$pro/$i")} ${q("$pro/$i")}.[1-9]* ${q("$pro/$name.patch.dat")} ${q(tl)}")
            }
            extract(listOf("$name.img"), false)
        }
    }

    fun superUnpack(parts: List<String>, autoExtract: Boolean, del: Boolean) {
        log("> 正在解析：super.img")
        val sel = parts.joinToString(" ") { "--partition=${q(it)}" }
        if (!exec("$dna lpunpack $sel ${q("$pro/super.img")} ${q(pro)}")) {
            log("> 提取失败！请将 log 发送开发者修复！"); return
        }
        // lpunpack leaves 0-byte images for empty slots; drop them.
        sh.list(pro, false).filter { it.endsWith(".img") && sh.size("$pro/$it") == 0L }.forEach { sh.rm("$pro/$it") }
        if (autoExtract) {
            val names = parts.ifEmpty { superPartitions().map { it.first } }
            extract(names.map { "$it.img" }.filter { sh.exists("$pro/$it") }, false)
        } else log("> 提取完成，文件位于：$pro")
        if (del) { log("> 正在删除：super.img"); sh.rm("$pro/super.img") }
    }

    // ---------- 合成 ----------

    private fun calcBlocks(bytes: Long, mode: Int): Long {
        val m = when (mode) {
            1 -> if (bytes < 104857600) 1.25 else if (bytes < 1073741824) 1.05 else 1.025
            2 -> if (bytes < 104857600) 1.20 else 1.025
            else -> 1.0
        }
        return ceil(bytes * m / 4096.0).toLong()
    }

    fun mkimg(dirs: List<String>, o: MkImgOptions) {
        ensureOut()
        for (i in dirs) {
            val infoFile = "$dro/config/${i}_info"
            val infoLines = sh.out("cat ${q(infoFile)}")?.lines()
            if (infoLines == null) { log("> 配置文件丢失：${i}_info"); continue }
            val info = infoLines.firstOrNull()?.trim().orEmpty()
            val img = "$out/$i.img"
            if (info == "boot" || info == "vendor_boot") {
                log("> 正在合成：$i.img <$info>")
                if (!exec("$dna repack_boot -i ${q("$dro/$i/$i.img")} -o ${q(img)} -d ${q("$dro/$i")}")) sh.rm(img)
                log(if (sh.exists(img)) "> 打包完成，文件位于：$out" else "> 打包失败！请将 log 发送开发者修复！")
                continue
            }
            val fs = "$dro/config/${i}_fs_config"
            val fc = "$dro/config/${i}_file_contexts"
            if (!sh.exists(fs) || !sh.exists(fc)) { log("> 配置文件丢失，无法完成打包！！！"); continue }
            exec("$dna fspatch ${q("$dro/$i")} ${q(fs)}")
            if (!o.erofs) {
                val dirSize = sh.out("$dna getsize ${q("$dro/$i")}")?.trim()?.split(Regex("\\s+"))?.firstOrNull()?.toLongOrNull() ?: 0L
                val blocks = if (!o.originalSize) {
                    calcBlocks(dirSize, 1)
                } else if (info == "ext") {
                    val orig = infoLines.getOrNull(1)?.let { Regex("[0-9]+").find(it)?.value?.toLongOrNull() } ?: dirSize
                    calcBlocks(orig, 0)
                } else calcBlocks(dirSize, 2)
                log("> 正在合成：$i.img <ext4>")
                val share = if (o.readOnly) "--share-dup " else ""
                val ok = exec("$dna mke2fs -T 1230768000 -b 4096 -L ${q(i)} -I 256 $share" +
                    "--fs-config ${q(fs)} --file-contexts ${q(fc)} --mount-point ${q("/$i")} " +
                    "--blocks $blocks ${q("$dro/$i")} ${q(img)}")
                if (!ok) sh.rm(img)
                if (o.resize && sh.exists(img)) { log("> 开始压缩：$i.img <ext4>"); exec("$dna resize2fs -M ${q(img)}") }
            } else {
                // Per user's dna_pack.sh: mount-point calibrated from fs_config (_a/_b), non-ASCII
                // file_contexts lines dropped, 64K pclusters, temp image then .bak swap.
                val base = i.removeSuffix("_a").removeSuffix("_b")
                val mnt = if (sh.ok("grep -q ${q("^$i/")} ${q(fs)}")) i
                    else if (sh.ok("grep -q ${q("^$base/")} ${q(fs)}")) base else i
                val fc2 = "$dro/config/.${i}_fc.ascii"
                sh.ok("LC_ALL=C grep -v \"$(printf '[\\200-\\377]')\" ${q(fc)} > ${q(fc2)}; true")
                val skipped = sh.out("LC_ALL=C grep -c \"$(printf '[\\200-\\377]')\" ${q(fc)}")?.trim()?.toIntOrNull() ?: 0
                if (skipped > 0) log("> 已跳过 $skipped 行含非 ASCII 字符的 contexts")
                val tmp = "$out/.$i.new.img"
                sh.rm(tmp)
                log("> 正在合成：$i.img <erofs ${o.compress},${o.level} -C65536 mount-point=$mnt>")
                val t0 = System.currentTimeMillis()
                val ok = exec("$dna mkerofs -z${o.compress},${o.level} -C 65536 -T 1230768000 --mount-point=$mnt " +
                    "--fs-config-file=${q(fs)} --file-contexts=${q(fc2)} ${q(tmp)} ${q("$dro/$i")}")
                sh.rm(fc2)
                if (!ok || !sh.ok("[ -s ${q(tmp)} ]")) sh.rm(tmp)
                else {
                    if (sh.exists(img)) sh.ok("mv -f ${q(img)} ${q("$img.bak")}")
                    sh.ok("mv -f ${q(tmp)} ${q(img)}")
                    val sz = sh.out("stat -c %s ${q(img)}")?.trim()?.toLongOrNull() ?: 0L
                    if (sz % 4096 != 0L) log("> 警告：$i.img 大小 $sz 未按 4096 对齐")
                    log("> 用时 ${(System.currentTimeMillis() - t0) / 1000}s，大小 ${"%.1f".format(sz / 1048576.0)} MB")
                }
            }
            if (!sh.exists(img)) { log("> 打包失败！请将 log 发送开发者修复！"); continue }
            postProcess(img, o.sparse, o.zstd, o.zstdLevel)
        }
    }

    private fun postProcess(img: String, sparse: Boolean, zstd: Boolean, level: Int) {
        var cur = img
        if (sparse) {
            log("> 开始转换：${img.substringAfterLast('/')} <sparse>")
            exec("$dna img2simg ${q(img)} ${q("$img.s")}")
            if (!sh.exists("$img.s")) { log("> 转换失败！！！"); return }
            sh.rm(img); sh.ok("mv ${q("$img.s")} ${q(img)}")
        }
        if (zstd) {
            log("> 正在转换：${cur.substringAfterLast('/')}.zst <zstd>")
            exec("$dna zstd -f -T0 -$level ${q(cur)} -o ${q("$cur.zst")}")
            if (!sh.exists("$cur.zst")) { log("> 转换失败！请将 log 发送开发者修复！"); return }
            sh.rm(cur); cur = "$cur.zst"
        }
        log("> 完成，文件位于：$out")
    }

    fun mksuper(images: List<String>, o: MkSuperOptions) {
        ensureOut()
        val superSize = (o.sizeGb * 1024 * 1024 * 1024).toLong()
        val ab = o.type == "AB" || o.type == "VAB"
        val args = StringBuilder("--metadata-size 65536 --super-name super ")
        if (o.sparse) args.append("--sparse ")
        var groupA = 0L; var groupB = 0L
        val done = HashSet<String>()
        val misaligned = ArrayList<String>()
        for (i in images) {
            if (sh.exists("$pro/$i") && gettype("$pro/$i") == "sparse") {
                log("> 转换为 raw：$i")
                exec("$dna simg2img ${q("$pro/$i")} ${q("$pro/$i.r")}")
                if (sh.exists("$pro/$i.r")) { sh.rm("$pro/$i"); sh.ok("mv ${q("$pro/$i.r")} ${q("$pro/$i")}") }
            }
            val image = i.substringAfterLast('/').removeSuffix(".img").removeSuffix("_a").removeSuffix("_b")
            if (!done.add(image)) continue
            val g = o.group
            if (ab) {
                val a = "$pro/${image}_a.img"; val b = "$pro/${image}_b.img"
                if (sh.exists(a) && sh.exists(b)) {
                    val sa = sh.size(a); val sb = sh.size(b)
                    if (sa % 4096 != 0L) misaligned += "${image}_a"; if (sb % 4096 != 0L) misaligned += "${image}_b"
                    groupA += sa; groupB += sb
                    args.append("--partition ${image}_a:none:$sa:${g}_a --image ${image}_a=${q(a)} ")
                    args.append("--partition ${image}_b:none:$sb:${g}_b --image ${image}_b=${q(b)} ")
                } else {
                    val p = "$pro/$image.img"
                    if (i != "$image.img") sh.ok("mv ${q("$pro/$i")} ${q(p)}")
                    val s = sh.size(p)
                    if (s % 4096 != 0L) misaligned += image
                    groupA += s; groupB += s
                    args.append("--partition ${image}_a:none:$s:${g}_a --image ${image}_a=${q(p)} ")
                    args.append("--partition ${image}_b:none:0:${g}_b ")
                }
            } else {
                val p = "$pro/$image.img"
                if (sh.exists(p)) {
                    val s = sh.size(p); groupA += s
                    if (s % 4096 != 0L) misaligned += image
                    args.append("--partition $image:none:$s:$g --image $image=${q(p)} ")
                }
            }
        }
        // Per user's dna_super.sh: 4K alignment, payload limit (~10 MiB reserved), free-space check.
        val maxPayload = superSize - 10L * 1024 * 1024
        log("> 合计：${"%.1f".format(groupA / 1048576.0)} MB | 上限 ${"%.1f".format(maxPayload / 1048576.0)} MB | 余量 ${"%.1f".format((maxPayload - groupA) / 1048576.0)} MB")
        if (groupA > maxPayload || groupB > maxPayload) { log("> 子分区合计超出 super 可用容量，请先精简分区"); return }
        if (misaligned.isNotEmpty()) { log("> 以下镜像未按 4096 对齐：${misaligned.joinToString()}"); return }
        val availKb = sh.out("df -k ${q(out)} | awk 'NR==2{print \$4}'")?.trim()?.toLongOrNull()
        val needKb = (if (o.sparse) groupA else superSize) / 1024 + 131072
        if (availKb != null && availKb < needKb) {
            log("> 剩余空间不足：可用 ${"%.2f".format(availKb / 1048576.0)} GiB，至少需要 ${"%.2f".format(needKb / 1048576.0)} GiB"); return
        }
        args.append("--device super:$superSize ")
        var groupSize = superSize / 2
        if (o.type == "VAB" || groupA > groupSize || groupB > groupSize) groupSize = superSize
        if (ab) {
            args.append("--metadata-slots 3 --group ${o.group}_a:$groupSize --group ${o.group}_b:$groupSize ")
        } else {
            args.append("--metadata-slots 2 --group ${o.group}:$superSize ")
        }
        if (o.type == "VAB") args.append("--virtual-ab ")
        val target = "$out/super.img"
        val tmp = "$out/.super.new.img"
        sh.rm(tmp)
        args.append("-F --output ${q(tmp)}")
        log("> 正在合成：super.img")
        val t0 = System.currentTimeMillis()
        if (!exec("$dna lpmake $args") || !sh.ok("[ -s ${q(tmp)} ]")) { sh.rm(tmp); log("> 打包失败，请将 log 发送开发者修复！"); return }
        sh.rm(target); sh.ok("mv -f ${q(tmp)} ${q(target)}")
        log("> 合成完成：${"%.1f".format(sh.size(target) / 1048576.0)} MB，用时 ${(System.currentTimeMillis() - t0) / 1000}s")
        if (o.zstd) {
            log("> 正在转换：super.img.zst <zstd>")
            exec("$dna zstd -f -T0 -${o.zstdLevel} ${q(target)} -o ${q("$out/super.img.zst")}")
            log(if (sh.exists("$out/super.img.zst")) "> 转换完成，文件位于：$out" else "> 转换失败！请将 log 发送开发者修复！")
        } else log("> 打包完成，文件位于：$out")
    }

    fun mkpayload(images: List<String>) {
        ensureOut()
        log("> 正在打包：payload.bin")
        val ok = exec("$dna payloadpack ${q("$out/payload.bin")} " + images.joinToString(" ") { q("$pro/$it") })
        log(if (ok) "> 打包完成，文件位于：$out" else "> 打包失败！请将 log 发送开发者修复！")
    }

    // ---------- 格式转换 ----------

    fun files(vararg ext: String): List<String> = sh.list(pro, false).filter { f -> ext.any { f.endsWith(it) } }

    fun simg2img(images: List<String>) = images.forEach { i ->
        val o = "$pro/${i.removeSuffix(".img")}.raw.img"
        log("> Sparse → Raw：$i")
        log(if (exec("$dna simg2img ${q("$pro/$i")} ${q(o)}")) "> 完成：$o" else "> 转换失败！")
    }

    fun img2simg(images: List<String>) = images.forEach { i ->
        val o = "$out/${i.removeSuffix(".img")}.img"
        log("> Raw → Sparse：$i")
        log(if (exec("$dna img2simg ${q("$pro/$i")} ${q(o)}")) "> 完成：$o" else "> 转换失败！")
    }

    fun zstdDecompress(files: List<String>, del: Boolean) = files.forEach { f ->
        log("> 解压：$f")
        val ok = exec("$dna zstd -d -f ${q("$pro/$f")} -o ${q("$pro/${f.removeSuffix(".zst")}")}")
        log(if (ok) "> 完成：$pro/${f.removeSuffix(".zst")}" else "> 解压失败！")
        if (ok && del) sh.rm("$pro/$f")
    }

    fun zstdCompress(files: List<String>, level: Int) = files.forEach { f ->
        log("> 压缩：$f (等级 $level)")
        val o = "$out/$f.zst"
        log(if (exec("$dna zstd -f -$level ${q("$pro/$f")} -o ${q(o)}")) "> 完成：$o" else "> 压缩失败！")
    }

    fun unzip(files: List<String>) = files.forEach { f ->
        log("> 解压：$f")
        log(if (exec("$dna unzip -o -d ${q(pro)} ${q("$pro/$f")}")) "> 完成：$pro" else "> 解压失败！")
    }

    fun repackBoot(images: List<String>) = images.forEach { i ->
        val n = i.removeSuffix(".img")
        val dir = "$dro/$n"
        if (!sh.isDir(dir)) { log("> 未找到分解目录：$dir，请先分解 $i"); return@forEach }
        log("> 合成：$i")
        val ok = exec("cd ${q(dir)} && $dna repack_boot -i ${q("$pro/$i")} -o ${q("$out/$i")} -d ${q(dir)}")
        log(if (ok) "> 完成：$out/$i" else "> 合成失败！请将 log 发送开发者修复！")
    }

    fun bootImages(): List<String> = imagesWithType().filter { it.second.contains("boot") }.map { it.first }

    fun ext4Images(): List<String> = imagesWithType().filter { it.second.startsWith("ext") }.map { it.first }

    fun shrink(images: List<String>) = images.forEach { i ->
        log("> EXT4 瘦身：$i")
        log(if (exec("$dna resize2fs -M ${q("$pro/$i")}")) "> 完成，大小：${sh.size("$pro/$i")} 字节" else "> 失败！")
    }

    // ---------- 其他功能 ----------

    fun vbmetaImages(): List<String> = images().filter { it.startsWith("vbmeta") }

    /** Disables dm-verity like the user's script: AVB0 check, .bak backup, byte 0x7B = 0x01. */
    fun disableAvb(images: List<String>) {
        for (i in images) {
            val f = "$pro/$i"
            val magic = sh.out("dd if=${q(f)} bs=1 count=4 2>/dev/null")
            if (magic != "AVB0") { log("> [错误] $i 不是有效的 AVB 2.0 镜像"); continue }
            val old = sh.out("dd if=${q(f)} bs=1 skip=123 count=1 2>/dev/null | od -An -tx1")?.trim().orEmpty()
            if (!sh.exists("$f.bak")) { sh.ok("cp ${q(f)} ${q("$f.bak")}"); log("> [备份] $i.bak") }
            val ok = sh.ok("printf '\\001' | dd of=${q(f)} bs=1 seek=123 count=1 conv=notrunc 2>/dev/null")
            log(if (ok) "> [成功] $i 0x7B: 0x${old.uppercase()} → 0x01（关闭 dm-verity）" else "> [失败] $i 写入失败")
        }
    }

    // ---------- Root ----------

    fun blockPartitions(): List<String> = sh.list("/dev/block/by-name", false)
        .ifEmpty { sh.out("ls /dev/block/by-name")?.lines()?.map { it.trim() }?.filter { it.isNotEmpty() }?.sorted() ?: emptyList() }

    fun dumpPartitions(parts: List<String>) {
        for (p in parts) {
            log("> 正在导出：$p")
            val ok = exec("dd if=/dev/block/by-name/${q(p)} of=${q("$pro/$p.img")} bs=4m 2>&1")
            log(if (ok) "> 导出完成：$pro/$p.img" else "> 导出失败：$p")
        }
    }

    companion object {
        val EXTRACTABLE = setOf("ext", "erofs", "f2fs", "sparse", "boot", "vendor_boot")
        fun human(b: Long): String = when {
            b >= 1L shl 30 -> "%.1fG".format(b / 1073741824.0)
            b >= 1L shl 20 -> "%.0fM".format(b / 1048576.0)
            else -> "${b / 1024}K"
        }
    }
}
