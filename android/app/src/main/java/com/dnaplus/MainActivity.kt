package com.dnaplus

import android.content.Context
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import com.dnaplus.core.Runner
import com.dnaplus.core.Tool
import com.dnaplus.ui.AboutScreen
import com.dnaplus.ui.HomeScreen
import com.dnaplus.ui.PartitionScreen
import com.dnaplus.ui.ToolScreen
import com.itos.coui.theme.CouiTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

sealed interface Screen {
    data object Home : Screen
    data class RunTool(val tool: Tool) : Screen
    data object Partitions : Screen
    data object About : Screen
}

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent { App() }
    }
}

/** App-wide settings kept in SharedPreferences. */
class Settings(context: Context) {
    private val sp = context.getSharedPreferences("settings", Context.MODE_PRIVATE)
    var rootMode: Boolean
        get() = sp.getBoolean("root", false)
        set(v) = sp.edit().putBoolean("root", v).apply()
}

fun outputDir(context: Context, root: Boolean): File =
    if (root) File("/storage/emulated/0/DNA-Plus/out")
    else File(context.getExternalFilesDir(null), "out").apply { mkdirs() }

/** Copies a SAF document into app storage so the CLI can read it in non-Root mode. */
fun importUri(context: Context, uri: Uri): File {
    var name = "input.bin"
    context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
        if (it.moveToFirst()) name = it.getString(0) ?: name
    }
    val dir = File(context.filesDir, "in").apply { mkdirs() }
    val dst = File(dir, name.replace('/', '_'))
    context.contentResolver.openInputStream(uri)!!.use { input -> dst.outputStream().use { input.copyTo(it) } }
    return dst
}

@Composable
fun App() {
    val context = LocalContext.current
    val dark = isSystemInDarkTheme()
    val settings = remember { Settings(context) }
    val runner = remember { Runner(context) }
    var screen by remember { mutableStateOf<Screen>(Screen.Home) }
    var rootMode by remember { mutableStateOf(settings.rootMode) }
    var rootAvailable by remember { mutableStateOf<Boolean?>(null) }

    LaunchedEffect(Unit) {
        rootAvailable = withContext(Dispatchers.IO) { runner.hasRoot() }
        if (rootAvailable == false && rootMode) { rootMode = false; settings.rootMode = false }
    }

    CouiTheme(darkTheme = dark) {
        BackHandler(enabled = screen != Screen.Home) { screen = Screen.Home }
        when (val s = screen) {
            Screen.Home -> HomeScreen(
                dark = dark,
                rootMode = rootMode,
                rootAvailable = rootAvailable,
                binaryPresent = runner.binaryPresent,
                onRootModeChange = { rootMode = it; settings.rootMode = it },
                onOpen = { screen = it },
            )
            is Screen.RunTool -> ToolScreen(s.tool, dark, rootMode, runner, outputDir(context, rootMode)) { screen = Screen.Home }
            Screen.Partitions -> PartitionScreen(dark, runner, outputDir(context, true)) { screen = Screen.Home }
            Screen.About -> AboutScreen(dark) { screen = Screen.Home }
        }
    }
}

@Composable
fun rememberFilePicker(onPicked: (List<Uri>) -> Unit) =
    rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { onPicked(it) }
