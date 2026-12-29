package com.dnaplus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.dnaplus.core.MkImgOptions
import com.dnaplus.core.MkSuperOptions
import com.dnaplus.core.Native
import com.dnaplus.core.Ops
import com.itos.coui.layout.CouiPageDefaults
import com.itos.coui.layout.Divider
import com.itos.coui.layout.Group
import com.itos.coui.switch.Switch
import com.itos.coui.text.CouiTextKind
import com.itos.coui.text.Text
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Everything the home page needs from the app state. */
class HomeState(
    val rootMode: Boolean,
    val rootAvailable: Boolean?,
    val storageGranted: Boolean,
    val binaryPresent: Boolean,
    val current: String?,
    val currentPath: String?,
    val projectCount: Int?,
)

@Composable
fun HomeScreen(
    dark: Boolean,
    s: HomeState,
    onRootModeChange: (Boolean) -> Unit,
    onGrantStorage: () -> Unit,
    onSheet: (String) -> Unit,
    onOpenMenu: () -> Unit,
    onPartitions: () -> Unit,
    onAbout: () -> Unit,
) {
    val colors = CouiPageDefaults.themeColors(dark)
    Page("DNA+", dark) {
        val modeSummary = when (s.rootAvailable) {
            null -> "正在检测 Root…"
            false -> "未检测到 Root：分解结果放在 App 私有目录"
            true -> if (s.rootMode) "已获取 Root：可直接读写分区与 /data" else "非 Root：分解结果放在 App 私有目录"
        }
        Group(title = "运行模式", colors = colors) {
            Line(colors, "Root 模式", modeSummary, onClick = null, trailing = {
                Switch(checked = s.rootMode, enabled = s.rootAvailable == true, onCheckedChange = onRootModeChange, dark = dark)
            })
            if (!s.storageGranted && !s.rootMode) {
                Divider()
                Line(colors, "授予所有文件访问权限", "工程目录在 /storage/emulated/0/DNA，需要此权限", onClick = onGrantStorage, trailing = { Arrow(colors) })
            }
            if (!s.binaryPresent) {
                Divider()
                Line(colors, "核心未打包", "APK 缺少 libdna.so，请使用 CI 构建的安装包")
            }
        }
        Group(title = "工程", colors = colors) {
            Line(
                colors, "选择工程", "当前工程：${s.current ?: "未选择"}",
                onClick = { onSheet("pick") },
                trailing = {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (s.projectCount != null) NumberFlow(s.projectCount, colors.summary, suffix = " 个", fontSize = 13.sp)
                        Arrow(colors)
                    }
                },
            )
            Divider()
            Line(colors, "新建工程", onClick = { onSheet("new") }, trailing = { Arrow(colors) })
            Divider()
            Line(colors, "删除工程", onClick = { onSheet("del") }, trailing = { Arrow(colors) })
        }
        Group(colors = colors) {
            Line(colors, "工程菜单", s.currentPath ?: "请先选择或新建工程", enabled = s.current != null,
                onClick = if (s.current != null) onOpenMenu else null, trailing = { Arrow(colors) })
        }
        Group(colors = colors) {
            Line(colors, "分区导出", if (s.rootMode) "从 /dev/block/by-name 导出分区到当前工程" else "需要开启 Root 模式",
                enabled = s.rootMode && s.current != null, onClick = if (s.rootMode && s.current != null) onPartitions else null,
                trailing = { Arrow(colors) })
            Divider()
            Line(colors, "关于", onClick = onAbout, trailing = { Arrow(colors) })
        }
    }
}

private data class MenuEntry(val title: String, val summary: String, val key: String, val group: String)

private val MENU_ENTRIES = listOf(
    MenuEntry("Payload Dumper", "提取 payload.bin / 卡刷包", "payload", "分解菜单"),
    MenuEntry("分解 dat-br", "new.dat(.br) → img → 自动分解", "datbr", "分解菜单"),
    MenuEntry("分解 img", "自动识别 ext4 / erofs / f2fs / boot", "unimg", "分解菜单"),
    MenuEntry("分解 super", "自动识别工程内 super.img", "unsuper", "分解菜单"),
    MenuEntry("合成 img", "ext4 / erofs，可选 sparse、zstd", "mkimg", "合成菜单"),
    MenuEntry("合成 super", "A-only / AB / VAB", "mksuper", "合成菜单"),
    MenuEntry("合成 payload", "把 img 打包为 payload.bin", "mkpayload", "合成菜单"),
    MenuEntry("合成 boot", "按原 boot 结构重新打包", "mkboot", "合成菜单"),
    MenuEntry("Sparse 转 Raw", "simg2img", "simg2img", "格式转换"),
    MenuEntry("Raw 转 Sparse", "img2simg，输出到 out", "img2simg", "格式转换"),
    MenuEntry("解压 .zst", "zstd -d", "unzst", "格式转换"),
    MenuEntry("压缩为 .zst", "zstd，输出到 out", "zst", "格式转换"),
    MenuEntry("解压 ZIP", "解压卡刷包到工程目录", "unzip", "格式转换"),
    MenuEntry("去除 AVB2.0 校验", "vbmeta 0x7B 写 0x01，自动备份", "avb", "其他功能"),
    MenuEntry("EXT4 瘦身", "resize2fs -M", "shrink", "其他功能"),
    MenuEntry("宽容内核", "后续补充", "todo", "其他功能"),
    MenuEntry("严格内核", "后续补充", "todo", "其他功能"),
    MenuEntry("将目标分区合并到 system 外层", "后续补充", "todo", "其他功能"),
)

@Composable
fun MenuScreen(dark: Boolean, path: String, onSheet: (String) -> Unit, onBack: () -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    var query by remember { mutableStateOf("") }
    var recents by remember { mutableStateOf(listOf<String>()) }
    val filtered = remember(query) {
        filterAndRank(MENU_ENTRIES, query) { listOf(it.title, it.summary, it.key, it.group) }
    }
    Page("工程菜单", dark, onBack = onBack) {
        Label(colors, path)
        SearchField(
            dark, query, { query = it }, "搜索分解、合成或转换功能",
            onSearch = { recents = rememberRecentQueries(recents, query) },
            onCancel = { query = "" },
        )
        if (query.isBlank() && recents.isNotEmpty()) {
            Label(colors, "最近搜索")
            Group(colors = colors) {
                recents.forEachIndexed { index, item ->
                    if (index > 0) Divider()
                    Line(colors, item, onClick = { query = item })
                }
            }
        }
        if (filtered.isEmpty()) SearchEmpty(dark, query)
        filtered.groupBy { it.group }.forEach { (group, entries) ->
            Group(title = group, colors = colors) {
                entries.forEachIndexed { index, entry ->
                    if (index > 0) Divider()
                    Line(colors, entry.title, entry.summary, onClick = {
                        recents = rememberRecentQueries(recents, entry.title)
                        onSheet(entry.key)
                    }, trailing = { Arrow(colors) })
                }
            }
        }
    }
}

@Composable
fun RunScreen(dark: Boolean, title: String, lines: List<String>, running: Boolean, onCancel: () -> Unit, onBack: () -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    val reduce = rememberReduceMotion()
    val logScroll = rememberScrollState()
    var query by remember { mutableStateOf("") }
    val shown = remember(lines.toList(), query) {
        val tail = if (lines.size > 800) lines.subList(lines.size - 800, lines.size) else lines
        if (query.isBlank()) tail else tail.filter { matchScore(query, it) > 0 }
    }
    LaunchedEffect(lines.size, running) {
        if (query.isBlank()) {
            if (reduce) logScroll.scrollTo(logScroll.maxValue)
            else logScroll.animateScrollTo(logScroll.maxValue)
        }
    }
    Page(title, dark, onBack = if (running) null else onBack) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = if (running) "运行中…" else "已结束",
                kind = CouiTextKind.GroupTitle,
                color = colors.summary,
            )
            NumberFlow(lines.size, colors.summary, prefix = "  ", suffix = " 行", fontSize = 13.sp)
        }
        SearchField(dark, query, { query = it }, "搜索日志")
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp).clip(RoundedCornerShape(16.dp))
                .background(Color(0xFF111111)).heightIn(min = 200.dp, max = 480.dp).padding(12.dp)
                .verticalScroll(logScroll),
        ) {
            if (shown.isEmpty()) {
                BasicText(
                    text = if (query.isBlank()) "等待输出…" else "没有匹配的日志",
                    style = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 11.sp, color = Color(0xFF9FFF9F)),
                )
            } else {
                BasicText(
                    text = shown.joinToString("\n"),
                    style = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 11.sp, color = Color(0xFF9FFF9F)),
                )
            }
        }
        if (running) Group(colors = colors) { Line(colors, "取消任务", onClick = onCancel) }
    }
}

@Composable
fun AboutScreen(dark: Boolean, onBack: () -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    Page("关于", dark, onBack = onBack) {
        Group(colors = colors) {
            Line(colors, "DNA+", "安卓 ROM 镜像工具箱，核心为纯 Rust 实现")
            Divider()
            Line(colors, "核心版本", Native.versionOrNull() ?: "JNI 库未加载")
            Divider()
            Line(colors, "界面", "COUI-Kit (MPL-2.0)")
            Divider()
            Line(colors, "致谢", "DNA_Android · dna-tools · COUI-Kit · AOSP")
        }
    }
}

internal fun confirmLabel(count: Int, enabled: Boolean = count > 0): String =
    if (!enabled || count <= 0) "确认" else "确认 $count"

/** Loads a list on IO, showing a placeholder until it arrives. */
@Composable
private fun <T> loaded(key: Any?, load: () -> T): T? {
    var v by remember(key) { mutableStateOf<T?>(null) }
    LaunchedEffect(key) { v = withContext(Dispatchers.IO) { load() } }
    return v
}

@Composable
private fun Loading(dark: Boolean, list: List<*>?, empty: String): Boolean {
    val colors = CouiPageDefaults.themeColors(dark)
    if (list == null) { Group(colors = colors) { Line(colors, "正在读取…") }; return false }
    if (list.isEmpty()) { Group(colors = colors) { Line(colors, empty) }; return false }
    return true
}

/**
 * Feature sheets of the project menu. [run] starts a job: title plus the work to do on [Ops].
 */
@Composable
fun FeatureSheet(dark: Boolean, key: String, ops: Ops, proShown: String, droShown: String,
                 visible: androidx.compose.runtime.MutableState<Boolean>, session: Int,
                 onDismiss: () -> Unit, run: (String, Ops.() -> Unit) -> Unit) {
    androidx.compose.runtime.key(session) {
    val colors = CouiPageDefaults.themeColors(dark)
    val sel = remember(key) { mutableStateListOf<String>() }
    var del by remember(key) { mutableStateOf(false) }
    when (key) {
        "payload" -> {
            val files = loaded(key) { ops.payloads() }
            var file by remember { mutableStateOf<String?>(null) }
            val parts = loaded(file) { file?.let { ops.payloadPartitions(it) } }
            Sheet(dark, visible, "Payload Dumper", "提取到：$proShown", confirm = confirmLabel(sel.size, file != null), confirmEnabled = file != null, onDismiss = onDismiss,
                onConfirm = { val f = file!!; val p = sel.toList(); run("Payload Dumper") { payload(f, p, del) } }) {
                Label(colors, "选择 payload 文件")
                if (Loading(dark, files, "工程内没有 .bin / .zip")) {
                    val pick = remember { mutableStateListOf<String>() }
                    CheckList(dark, files!!.map { it to it }, pick, multi = false)
                    LaunchedEffect(pick.toList()) { file = pick.firstOrNull(); sel.clear() }
                }
                if (file != null) {
                    Label(colors, "选择要提取的分区（不选则全部）")
                    if (Loading(dark, parts, "无法读取分区列表")) CheckList(dark, parts!!, sel, multi = true)
                }
                SwitchLine(dark, "删除源文件", del) { del = it }
            }
        }
        "datbr" -> {
            val list = loaded(key) { ops.dats() }
            Sheet(dark, visible, "分解 dat-br", "支持多选，转换后自动分解", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss,
                onConfirm = { val l = sel.toList(); run("分解 dat-br") { datBr(l, del) } }) {
                if (Loading(dark, list, "工程内没有 new.dat / new.dat.br")) CheckList(dark, list!!.map { it to it }, sel, true)
                SwitchLine(dark, "删除源文件", del) { del = it }
            }
        }
        "unimg" -> {
            val list = loaded(key) { ops.imagesWithType() }
            Sheet(dark, visible, "分解 img", "自动识别格式，分解到：$droShown", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss,
                onConfirm = { val l = sel.toList(); run("分解 img") { extract(l, del) } }) {
                if (Loading(dark, list, "工程内没有 .img")) CheckList(dark, list!!.map { (n, t) -> n to "$n ($t)" }, sel, true)
                SwitchLine(dark, "删除源文件", del) { del = it }
            }
        }
        "unsuper" -> {
            val has = loaded(key) { ops.hasSuper() }
            val parts = loaded("$key-p") { if (ops.hasSuper()) ops.superPartitions() else emptyList() }
            var auto by remember { mutableStateOf(true) }
            Sheet(dark, visible, "分解 super", if (has == false) "未发现：super.img" else "已识别：$proShown/super.img",
                confirm = confirmLabel(sel.size, has == true), confirmEnabled = has == true, onDismiss = onDismiss,
                onConfirm = { val l = sel.toList(); val a = auto; run("分解 super") { superUnpack(l, a, del) } }) {
                if (has == true) {
                    Label(colors, "选择要提取的分区（不选则全部）")
                    if (Loading(dark, parts, "无法读取分区表")) CheckList(dark, parts!!, sel, true)
                }
                SwitchLine(dark, "自动分解提取的 IMG", auto) { auto = it }
                SwitchLine(dark, "删除源文件", del) { del = it }
            }
        }
        "mkimg" -> {
            val list = loaded(key) { ops.unpackedDirs() }
            var o by remember { mutableStateOf(MkImgOptions()) }
            val cmps = listOf("lz4", "lz4hc", "lzma", "zstd")
            Sheet(dark, visible, "合成 img", "输出到：$proShown/out", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss,
                onConfirm = { val l = sel.toList(); val opt = o; run("合成 img") { mkimg(l, opt) } }) {
                if (Loading(dark, list, "还没有分解过的目录")) CheckList(dark, list!!.map { it to it }, sel, true)
                Label(colors, "打包方式")
                Choice(dark, listOf("ext4", "erofs"), if (o.erofs) 1 else 0) { o = o.copy(erofs = it == 1) }
                if (!o.erofs) {
                    Label(colors, "分区读写")
                    Choice(dark, listOf("读写 rw", "只读 ro"), if (o.readOnly) 1 else 0) { o = o.copy(readOnly = it == 1) }
                    Label(colors, "打包大小")
                    Choice(dark, listOf("自动计算大小", "原 img 大小"), if (o.originalSize) 1 else 0) { o = o.copy(originalSize = it == 1) }
                    SwitchLine(dark, "压缩镜像空间", o.resize) { o = o.copy(resize = it) }
                } else {
                    Label(colors, "压缩方式")
                    Choice(dark, cmps, cmps.indexOf(o.compress)) { o = o.copy(compress = cmps[it]) }
                    Stepper(dark, "压缩等级", o.level, 0..9) { o = o.copy(level = it) }
                }
                SwitchLine(dark, "启用 Sparse", o.sparse) { o = o.copy(sparse = it) }
                SwitchLine(dark, "启用 Zstd", o.zstd) { o = o.copy(zstd = it) }
                if (o.zstd) Stepper(dark, "ZSTD 压缩比", o.zstdLevel, 1..22) { o = o.copy(zstdLevel = it) }
            }
        }
        "mksuper" -> {
            val list = loaded(key) { ops.images().filter { it != "super.img" } }
            var o by remember { mutableStateOf(MkSuperOptions()) }
            var size by remember { mutableStateOf("8.5") }
            val types = listOf("A", "AB", "VAB")
            Sheet(dark, visible, "合成 super", "输出到：$proShown/out", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty() && size.toDoubleOrNull() != null && o.group.isNotBlank(),
                onDismiss = onDismiss,
                onConfirm = { val l = sel.toList(); val opt = o.copy(sizeGb = size.toDouble()); run("合成 super") { mksuper(l, opt) } }) {
                Label(colors, "选择要打包的 IMG（工程内全部 img）")
                if (Loading(dark, list, "工程内没有 .img")) CheckList(dark, list!!.map { it to it }, sel, true)
                Label(colors, "打包类型")
                Choice(dark, listOf("A-only", "AB", "VAB"), types.indexOf(o.type)) { o = o.copy(type = types[it]) }
                Label(colors, "super.img 总大小（G）")
                Field(dark, size) { size = it }
                Label(colors, "动态分区簇名")
                Field(dark, o.group) { o = o.copy(group = it.trim()) }
                SwitchLine(dark, "启用 Sparse", o.sparse) { o = o.copy(sparse = it) }
                SwitchLine(dark, "启用 Zstd", o.zstd) { o = o.copy(zstd = it) }
                if (o.zstd) Stepper(dark, "ZSTD 压缩比", o.zstdLevel, 1..22) { o = o.copy(zstdLevel = it) }
            }
        }
        "mkpayload" -> {
            val list = loaded(key) { ops.images() }
            Sheet(dark, visible, "合成 payload", "输出到：$proShown/out/payload.bin", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss,
                onConfirm = { val l = sel.toList(); run("合成 payload") { mkpayload(l) } }) {
                if (Loading(dark, list, "工程内没有 .img")) CheckList(dark, list!!.map { it to it }, sel, true)
            }
        }
        "avb" -> {
            val list = loaded(key) { ops.vbmetaImages() }
            Sheet(dark, visible, "去除 AVB2.0 校验", "0x7B 写入 0x01（仅关闭 dm-verity），原文件备份为 .bak", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(),
                onDismiss = onDismiss, onConfirm = { val l = sel.toList(); run("去除 AVB2.0 校验") { disableAvb(l) } }) {
                if (Loading(dark, list, "工程内没有 vbmeta*.img")) CheckList(dark, list!!.map { it to it }, sel, true)
            }
        }
        "simg2img", "img2simg", "unzst", "zst", "unzip", "mkboot", "shrink" -> {
            val (title, empty) = when (key) {
                "simg2img" -> "Sparse 转 Raw" to "工程内没有 sparse 镜像"
                "img2simg" -> "Raw 转 Sparse" to "工程内没有 raw 镜像"
                "unzst" -> "解压 .zst" to "工程内没有 .zst"
                "zst" -> "压缩为 .zst" to "工程内没有 .img"
                "unzip" -> "解压 ZIP" to "工程内没有 .zip"
                "mkboot" -> "合成 boot" to "工程内没有 boot 类镜像"
                else -> "EXT4 瘦身" to "工程内没有 ext4 镜像"
            }
            val list = loaded(key) {
                when (key) {
                    "simg2img" -> ops.imagesWithType().filter { it.second == "sparse" }.map { it.first }
                    "img2simg" -> ops.imagesWithType().filter { it.second != "sparse" }.map { it.first }
                    "unzst" -> ops.files(".zst")
                    "zst" -> ops.images()
                    "unzip" -> ops.files(".zip")
                    "mkboot" -> ops.bootImages()
                    else -> ops.ext4Images()
                }
            }
            var level by remember { mutableIntStateOf(19) }
            Sheet(dark, visible, title, confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss, onConfirm = {
                val l = sel.toList(); val lv = level; val d = del
                run(title) {
                    when (key) {
                        "simg2img" -> simg2img(l)
                        "img2simg" -> img2simg(l)
                        "unzst" -> zstdDecompress(l, d)
                        "zst" -> zstdCompress(l, lv)
                        "unzip" -> unzip(l)
                        "mkboot" -> repackBoot(l)
                        else -> shrink(l)
                    }
                }
            }) {
                if (Loading(dark, list, empty)) CheckList(dark, list!!.map { it to it }, sel, true)
                if (key == "zst") Stepper(dark, "ZSTD 压缩比", level, 1..22) { level = it }
                if (key == "unzst") SwitchLine(dark, "删除源文件", del) { del = it }
            }
        }
        "dump" -> {
            val parts = loaded(key) { ops.blockPartitions() }
            Sheet(dark, visible, "分区导出", "导出到：$proShown", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss,
                onConfirm = { val l = sel.toList(); run("分区导出") { dumpPartitions(l) } }) {
                if (Loading(dark, parts, "无法读取 /dev/block/by-name")) CheckList(dark, parts!!.map { it to it }, sel, true)
            }
        }
    }
    }
}

/** Selection, creation and deletion of projects. */
@Composable
fun ProjectSheet(dark: Boolean, key: String, projects: List<String>?, current: String?,
                visible: androidx.compose.runtime.MutableState<Boolean>, session: Int, onDismiss: () -> Unit,
                 onPick: (String) -> Unit, onCreate: (String) -> Unit, onDelete: (List<String>) -> Unit) {
    androidx.compose.runtime.key(session) {
    val colors = CouiPageDefaults.themeColors(dark)
    val sel = remember(key) { mutableStateListOf<String>().apply { if (key == "pick" && current != null) add(current) } }
    when (key) {
        "pick" -> Sheet(dark, visible, "选择工程", "/storage/emulated/0/DNA/", confirm = confirmLabel(sel.size), confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss,
            onConfirm = { onPick(sel.first()) }) {
            if (Loading(dark, projects, "还没有工程，先新建一个")) CheckList(dark, projects!!.map { it to it }, sel, false)
        }
        "new" -> {
            var name by remember { mutableStateOf("") }
            Sheet(dark, visible, "新建工程", "自动加 DNA_ 前缀", confirm = "新建", confirmEnabled = name.isNotBlank(), onDismiss = onDismiss,
                onConfirm = { onCreate(name) }) {
                Field(dark, name, "工程名，如 C17") { name = it }
            }
        }
        "del" -> Sheet(dark, visible, "删除工程", "同时删除工程目录和分解数据，无法恢复", confirm = if (sel.isEmpty()) "删除" else "删除 ${sel.size}",
            confirmEnabled = sel.isNotEmpty(), onDismiss = onDismiss, onConfirm = { onDelete(sel.toList()) }) {
            if (Loading(dark, projects, "没有可删除的工程")) CheckList(dark, projects!!.map { it to it }, sel, true)
        }
    }
    }
}
