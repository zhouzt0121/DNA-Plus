package com.dnaplus

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Environment
import android.provider.Settings as AndroidSettings
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import com.dnaplus.core.Ops
import com.dnaplus.core.Projects
import com.dnaplus.core.Shell
import com.dnaplus.ui.AboutScreen
import com.dnaplus.ui.FeatureSheet
import com.dnaplus.ui.HomeScreen
import com.dnaplus.ui.HomeState
import com.dnaplus.ui.MenuScreen
import com.dnaplus.ui.ProjectSheet
import com.dnaplus.ui.RunScreen
import com.dnaplus.ui.ToastHost
import com.dnaplus.ui.rememberToaster
import com.itos.coui.theme.CouiTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

enum class Screen { Home, Menu, Run, About }

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent { App() }
    }
}

private fun prefs(c: Context) = c.getSharedPreferences("settings", Context.MODE_PRIVATE)

@Composable
fun App() {
    val context = LocalContext.current
    val dark = isSystemInDarkTheme()
    val scope = rememberCoroutineScope()
    val toaster = rememberToaster()
    val projects = remember { Projects(context) }
    val dnaPath = remember { Shell.dnaBinary(context.applicationInfo.nativeLibraryDir) }
    var rootMode by remember { mutableStateOf(prefs(context).getBoolean("root", false)) }
    var rootAvailable by remember { mutableStateOf<Boolean?>(null) }
    var storage by remember { mutableStateOf(Environment.isExternalStorageManager()) }
    var current by remember { mutableStateOf(projects.current) }
    var screen by remember { mutableStateOf(Screen.Home) }
    var sheet by remember { mutableStateOf<String?>(null) }
    val sheetVisible = remember { mutableStateOf(false) }
    var sheetSession by remember { mutableIntStateOf(0) }
    var projectList by remember { mutableStateOf<List<String>?>(null) }
    var refresh by remember { mutableIntStateOf(0) }
    val log = remember { mutableStateListOf<String>() }
    var runTitle by remember { mutableStateOf("") }
    var running by remember { mutableStateOf(false) }
    var runningShell by remember { mutableStateOf<Shell?>(null) }

    fun shell() = Shell(dnaPath, rootMode)
    fun openSheet(key: String) {
        sheet = key
        sheetSession++
        sheetVisible.value = true
    }

    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle) {
        val obs = LifecycleEventObserver { _, e -> if (e == Lifecycle.Event.ON_RESUME) storage = Environment.isExternalStorageManager() }
        lifecycle.addObserver(obs)
        onDispose { lifecycle.removeObserver(obs) }
    }
    LaunchedEffect(Unit) {
        rootAvailable = withContext(Dispatchers.IO) { Shell.hasRoot() }
        if (rootAvailable == false && rootMode) { rootMode = false; prefs(context).edit().putBoolean("root", false).apply() }
    }
    LaunchedEffect(rootMode, storage, refresh) {
        val sh = shell()
        val listed = withContext(Dispatchers.IO) { sh.mkdirs(if (rootMode) Projects.ROOT_REAL else Projects.EXTERNAL_ROOT); projects.list(sh) }
        projectList = listed
        if (current != null && listed.contains(current) == false) { current = null; projects.current = null }
    }

    fun ops(): Ops? {
        val name = current ?: return null
        val sh = shell()
        return Ops(sh, projects.proReal(name, rootMode), projects.dro(name, rootMode)) { log += it }
    }

    fun startJob(title: String, work: Ops.() -> Unit) {
        val o = ops() ?: return
        runningShell = o.sh
        sheetVisible.value = false; log.clear(); runTitle = title; running = true; screen = Screen.Run
        toaster.loading("job", "正在运行：$title")
        scope.launch {
            withContext(Dispatchers.IO) {
                try { o.ensureOut(); o.work() } catch (e: Throwable) { log += "> 异常：${e.message}" }
            }
            running = false
            refresh++
            val failed = log.any { it.contains("失败") || it.contains("异常") }
            if (failed) toaster.error("job", "$title 已结束，请查看日志")
            else toaster.success("job", "$title 已完成")
        }
    }

    CouiTheme(darkTheme = dark) {
        BackHandler(enabled = sheetVisible.value) { sheetVisible.value = false }
        BackHandler(enabled = !sheetVisible.value && screen != Screen.Home && !running) {
            screen = if (screen == Screen.Run) Screen.Menu else Screen.Home
        }
        Box(Modifier.fillMaxSize()) {
            when (screen) {
                Screen.Home -> HomeScreen(
                    dark = dark,
                    s = HomeState(rootMode, rootAvailable, storage, File(dnaPath).exists(), current,
                        current?.let { projects.pro(it) + "/" }, projectList?.size),
                    onRootModeChange = { rootMode = it; prefs(context).edit().putBoolean("root", it).apply() },
                    onGrantStorage = {
                        context.startActivity(Intent(AndroidSettings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                            Uri.parse("package:${context.packageName}")))
                    },
                    onSheet = { openSheet(it); if (it != "new") refresh++ },
                    onOpenMenu = { screen = Screen.Menu },
                    onPartitions = { openSheet("dump") },
                    onAbout = { screen = Screen.About },
                )
                Screen.Menu -> MenuScreen(dark, current?.let { projects.pro(it) + "/" } ?: "",
                    onSheet = { if (it == "todo") toaster.show("后续补充") else openSheet(it) }) { screen = Screen.Home }
                Screen.Run -> RunScreen(dark, runTitle, log, running, onCancel = {
                    runningShell?.cancel()
                    toaster.show("已请求取消任务")
                }) { screen = Screen.Menu }
                Screen.About -> AboutScreen(dark) { screen = Screen.Home }
            }

            val k = sheet
            if (k == "pick" || k == "new" || k == "del") {
                ProjectSheet(dark, k, projectList, current, sheetVisible, sheetSession, onDismiss = { sheetVisible.value = false },
                    onPick = { current = it; projects.current = it; sheetVisible.value = false; toaster.success("project", "已选择 $it") },
                    onCreate = { name ->
                        val sh = shell()
                        toaster.loading("project", "正在创建工程…")
                        scope.launch {
                            val r = withContext(Dispatchers.IO) { projects.create(sh, name) }
                            r.onSuccess { current = it; projects.current = it; sheetVisible.value = false; refresh++; toaster.success("project", "已创建 $it") }
                                .onFailure { toaster.error("project", it.message ?: "创建失败") }
                        }
                    },
                    onDelete = { names ->
                        val sh = shell()
                        toaster.loading("project", "正在删除工程…")
                        scope.launch {
                            withContext(Dispatchers.IO) { names.forEach { projects.delete(sh, it) } }
                            if (current in names) current = null
                            sheetVisible.value = false; refresh++; toaster.success("project", "已删除 ${names.size} 个工程")
                        }
                    })
            } else if (k != null) {
                val o = ops()
                LaunchedEffect(k, current) {
                    if (o == null) {
                        sheetVisible.value = false
                        toaster.error("project", "请先选择工程")
                    }
                }
                if (o != null) {
                    val name = current!!
                    FeatureSheet(dark, k, o, projects.pro(name), projects.dro(name, rootMode), sheetVisible, sheetSession,
                        onDismiss = { sheetVisible.value = false }) { t, w ->
                        startJob(t, w)
                    }
                }
            }
            ToastHost(toaster, dark)
        }
    }
}
