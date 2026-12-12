package com.dnaplus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.dnaplus.Screen
import com.dnaplus.core.Category
import com.dnaplus.core.Native
import com.dnaplus.core.Runner
import com.dnaplus.core.Tool
import com.dnaplus.core.Tools
import com.dnaplus.importUri
import com.dnaplus.rememberFilePicker
import com.itos.coui.button.Button
import com.itos.coui.button.CouiButtonStyle
import com.itos.coui.layout.CouiPageColors
import com.itos.coui.layout.CouiPageDefaults
import com.itos.coui.layout.Divider
import com.itos.coui.layout.Group
import com.itos.coui.layout.Item
import com.itos.coui.switch.Switch
import com.itos.coui.text.CouiTextKind
import com.itos.coui.text.Text
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

@Composable
private fun Line(colors: CouiPageColors, title: String, summary: String? = null, onClick: (() -> Unit)? = null,
                trailing: @Composable () -> Unit = {}) {
    Item(
        summary = summary?.let { { Text(text = it, kind = CouiTextKind.ItemSummary, color = colors.summary) } },
        trailing = trailing,
        onClick = onClick,
    ) { Text(text = title, kind = CouiTextKind.ItemTitle, color = colors.title) }
}

@Composable
fun HomeScreen(
    dark: Boolean,
    rootMode: Boolean,
    rootAvailable: Boolean?,
    binaryPresent: Boolean,
    onRootModeChange: (Boolean) -> Unit,
    onOpen: (Screen) -> Unit,
) {
    val colors = CouiPageDefaults.themeColors(dark)
    Page("DNA+", dark) {
        val modeSummary = when (rootAvailable) {
            null -> "正在检测 Root…"
            false -> "未检测到 Root，使用非 Root 模式（文件需先导入）"
            true -> if (rootMode) "Root 模式：可直接读写任意路径和分区" else "非 Root 模式：处理导入到 App 内的文件"
        }
        Group(title = "运行模式", colors = colors) {
            Line(colors, "Root 模式", modeSummary, trailing = {
                Switch(checked = rootMode, enabled = rootAvailable == true, onCheckedChange = onRootModeChange, dark = dark)
            })
            if (!binaryPresent) {
                Divider()
                Line(colors, "核心未打包", "APK 缺少 libdna.so，请使用 CI 构建的安装包")
            }
        }
        for (cat in Category.entries) {
            Group(title = cat.title, colors = colors) {
                Tools.all.filter { it.category == cat }.forEachIndexed { i, t ->
                    if (i > 0) Divider()
                    Line(colors, t.title, t.summary, onClick = { onOpen(Screen.RunTool(t)) })
                }
            }
        }
        Group(title = "Root 工具", colors = colors) {
            Line(colors, "分区导出", if (rootMode) "从 /dev/block/by-name 导出分区镜像" else "需要开启 Root 模式",
                onClick = if (rootMode) ({ onOpen(Screen.Partitions) }) else null)
        }
        Group(colors = colors) {
            Line(colors, "关于", "DNA+ ${Native.versionOrNull() ?: ""}".trim(), onClick = { onOpen(Screen.About) })
        }
    }
}

@Composable
private fun LogBox(colors: CouiPageColors, lines: List<String>) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp).background(colors.card)
            .heightIn(min = 120.dp).padding(12.dp).horizontalScroll(rememberScrollState()),
    ) {
        val shown = if (lines.size > 500) lines.subList(lines.size - 500, lines.size) else lines
        BasicText(
            text = if (shown.isEmpty()) "（暂无输出）" else shown.joinToString("\n"),
            style = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 11.sp, color = colors.title),
        )
    }
}

@Composable
private fun Field(colors: CouiPageColors, value: String, onChange: (String) -> Unit) {
    BasicTextField(
        value = value,
        onValueChange = onChange,
        textStyle = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 13.sp, color = colors.title),
        cursorBrush = SolidColor(colors.accent),
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp).background(colors.card).padding(14.dp),
    )
}

@Composable
fun ToolScreen(tool: Tool, dark: Boolean, rootMode: Boolean, runner: Runner, outDir: File, onBack: () -> Unit) {
    val context = LocalContext.current
    val colors = CouiPageDefaults.themeColors(dark)
    val scope = rememberCoroutineScope()
    val inputs = remember { mutableStateListOf<String>() }
    var outPath by remember { mutableStateOf(File(outDir, tool.id).absolutePath) }
    var template by remember { mutableStateOf(tool.template) }
    val log = remember { mutableStateListOf<String>() }
    var running by remember { mutableStateOf(false) }
    var progress by remember { mutableIntStateOf(-1) }
    var exit by remember { mutableStateOf<Int?>(null) }

    val picker = rememberFilePicker { uris ->
        if (uris.isEmpty()) return@rememberFilePicker
        scope.launch {
            log += "正在导入 ${uris.size} 个文件…"
            val files = withContext(Dispatchers.IO) { uris.mapNotNull { runCatching { importUri(context, it) }.getOrNull() } }
            inputs += files.map { it.absolutePath }
            log += "已导入：" + files.joinToString { it.name }
        }
    }

    fun expanded(): List<String> {
        val ins = inputs.toList()
        return runner.split(template).flatMap { a ->
            when {
                a == "{in}" -> ins
                else -> listOf(a.replace("{out}", outPath).replace("{in}", ins.joinToString(" ")))
            }
        }
    }

    Page(tool.title, dark, onBack = onBack) {
        Group(title = "输入", footer = if (tool.inputDir) "此工具需要目录；可填入之前解包输出的目录路径" else null, colors = colors) {
            if (inputs.isEmpty()) Line(colors, "未选择", if (rootMode) "Root 模式下可直接填写路径" else "点下方按钮导入文件")
            inputs.forEachIndexed { i, p ->
                if (i > 0) Divider()
                Line(colors, File(p).name, p, onClick = { inputs.removeAt(i) })
            }
        }
        Row(Modifier.fillMaxWidth().padding(16.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(modifier = Modifier.weight(1f), onClick = { picker.launch(arrayOf("*/*")) }, enabled = !running) {
                Text(text = "导入文件", kind = CouiTextKind.Button)
            }
            Button(modifier = Modifier.weight(1f), onClick = { inputs.clear() }, enabled = !running && inputs.isNotEmpty()) {
                Text(text = "清空", kind = CouiTextKind.Button)
            }
        }
        Group(title = "手动添加路径（目录或 Root 路径）", colors = colors) {}
        var manual by remember { mutableStateOf("") }
        Field(colors, manual) { manual = it }
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
            Button(modifier = Modifier.fillMaxWidth(), onClick = { if (manual.isNotBlank()) { inputs += manual.trim(); manual = "" } }) {
                Text(text = "添加路径", kind = CouiTextKind.Button)
            }
        }
        Group(title = "输出目录", colors = colors) {}
        Field(colors, outPath) { outPath = it }
        Group(title = "参数（{in} 输入，{out} 输出目录）", footer = "dna ${tool.id} " + expanded().joinToString(" "), colors = colors) {}
        Field(colors, template) { template = it }
        Row(Modifier.fillMaxWidth().padding(16.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                modifier = Modifier.weight(1f),
                style = CouiButtonStyle.Primary,
                enabled = !running,
                onClick = {
                    running = true; progress = -1; exit = null; log.clear()
                    scope.launch {
                        val code = withContext(Dispatchers.IO) {
                            if (rootMode) runner.su("mkdir -p '$outPath'") else File(outPath).mkdirs()
                            runner.run(tool.id, expanded(), rootMode) { line ->
                                Runner.parsePercent(line)?.let { progress = it }
                                log += line
                            }
                        }
                        exit = code; running = false
                    }
                },
            ) { Text(text = if (running) "运行中…" else "开始", kind = CouiTextKind.Button) }
            Button(modifier = Modifier.weight(1f), enabled = running, onClick = { runner.cancel() }) {
                Text(text = "取消", kind = CouiTextKind.Button)
            }
        }
        val status = when {
            running && progress >= 0 -> "进行中 $progress%"
            running -> "进行中"
            exit == 0 -> "完成，输出在 $outPath"
            exit != null -> "失败（退出码 $exit）"
            else -> "就绪"
        }
        Group(title = "日志", footer = status, colors = colors) {}
        LogBox(colors, log)
    }
}

@Composable
fun PartitionScreen(dark: Boolean, runner: Runner, outDir: File, onBack: () -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    val scope = rememberCoroutineScope()
    val parts = remember { mutableStateListOf<String>() }
    val log = remember { mutableStateListOf<String>() }
    var busy by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        val out = withContext(Dispatchers.IO) { runner.su("ls /dev/block/by-name") }
        if (out == null) log += "无法读取分区表（Root 被拒绝？）"
        else parts += out.lines().map { it.trim() }.filter { it.isNotEmpty() }.sorted()
    }
    Page("分区导出", dark, onBack = onBack) {
        Group(title = "日志", footer = "导出到 ${outDir.absolutePath}", colors = colors) {}
        LogBox(colors, log)
        Group(title = "分区（点击导出）", colors = colors) {
            parts.forEachIndexed { i, p ->
                if (i > 0) Divider()
                Line(colors, p, onClick = if (busy) null else ({
                    busy = true
                    scope.launch {
                        log += "导出 $p …"
                        val r = withContext(Dispatchers.IO) {
                            runner.su("mkdir -p '${outDir.absolutePath}' && dd if=/dev/block/by-name/$p of='${outDir.absolutePath}/$p.img' bs=4m 2>&1", timeoutSec = 1800)
                        }
                        log += if (r != null) "完成：${outDir.absolutePath}/$p.img" else "失败：$p"
                        busy = false
                    }
                }))
            }
        }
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
            Line(colors, "致谢", "tao1996/DNA_Android · tao1996/dna-tools · ItosEO/COUI-Kit · AOSP")
        }
    }
}
