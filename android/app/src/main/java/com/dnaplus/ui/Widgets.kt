package com.dnaplus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.itos.coui.button.Button
import com.itos.coui.button.CouiButtonStyle
import com.itos.coui.layout.CouiPageColors
import com.itos.coui.layout.CouiPageDefaults
import com.itos.coui.layout.Item
import com.itos.coui.switch.Switch
import com.itos.coui.text.CouiTextKind
import com.itos.coui.text.Text

@Composable
fun Line(
    colors: CouiPageColors, title: String, summary: String? = null, onClick: (() -> Unit)? = null,
    enabled: Boolean = true, trailing: @Composable () -> Unit = {},
) {
    Item(
        summary = summary?.let { { Text(text = it, kind = CouiTextKind.ItemSummary, color = colors.summary) } },
        trailing = trailing,
        onClick = onClick,
        enabled = enabled,
    ) { Text(text = title, kind = CouiTextKind.ItemTitle, color = if (enabled) colors.title else colors.disabled) }
}

@Composable
fun Arrow(colors: CouiPageColors) = Text(text = "›", kind = CouiTextKind.ItemTitle, color = colors.summary)

/** Bottom floating sheet used for every selection / creation / deletion dialog. */
@Composable
fun Sheet(
    dark: Boolean,
    title: String,
    subtitle: String? = null,
    confirm: String = "确认",
    danger: Boolean = false,
    confirmEnabled: Boolean = true,
    onDismiss: () -> Unit,
    onConfirm: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    val colors = CouiPageDefaults.themeColors(dark)
    Dialog(onDismissRequest = onDismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Box(Modifier.fillMaxSize().clickable(onClick = onDismiss), contentAlignment = Alignment.BottomCenter) {
            Column(
                Modifier.fillMaxWidth().heightIn(max = 640.dp)
                    .clip(RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp))
                    .background(colors.background)
                    .clickable(enabled = false) {}
                    .navigationBarsPadding()
                    .padding(top = 20.dp, bottom = 16.dp),
            ) {
                Text(modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp), text = title,
                    kind = CouiTextKind.SheetTitle, color = colors.title)
                if (subtitle != null) Text(modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 4.dp),
                    text = subtitle, kind = CouiTextKind.ItemSummary, color = colors.summary)
                Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()), content = content)
                Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Button(modifier = Modifier.weight(1f), onClick = onDismiss, dark = dark, text = "取消")
                    Button(modifier = Modifier.weight(1f), onClick = onConfirm, enabled = confirmEnabled, dark = dark,
                        style = CouiButtonStyle.Primary,
                        text = confirm)
                }
                if (danger) Spacer(Modifier.size(0.dp))
            }
        }
    }
}

@Composable
private fun Check(on: Boolean, colors: CouiPageColors) {
    Box(
        Modifier.size(22.dp).clip(CircleShape)
            .background(if (on) colors.accent else Color.Transparent)
            .border(2.dp, if (on) colors.accent else colors.summary.copy(alpha = .5f), CircleShape),
        contentAlignment = Alignment.Center,
    ) { if (on) Box(Modifier.size(8.dp).clip(CircleShape).background(Color.White)) }
}

/** Card of selectable rows. [items] are id to label; [selected] holds ids. */
@Composable
fun CheckList(dark: Boolean, items: List<Pair<String, String>>, selected: SnapshotStateList<String>, multi: Boolean) {
    val colors = CouiPageDefaults.themeColors(dark)
    Card(colors) {
        items.forEach { (id, label) ->
            Line(colors, label, onClick = {
                if (multi) { if (id in selected) selected.remove(id) else selected.add(id) }
                else { selected.clear(); selected.add(id) }
            }, trailing = { Check(id in selected, colors) })
        }
    }
}

@Composable
fun Card(colors: CouiPageColors, content: @Composable ColumnScope.() -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp)
            .clip(RoundedCornerShape(16.dp)).background(colors.card),
        content = content,
    )
}

@Composable
fun Label(colors: CouiPageColors, text: String) =
    Text(modifier = Modifier.padding(start = 32.dp, top = 12.dp, bottom = 4.dp), text = text,
        kind = CouiTextKind.GroupTitle, color = colors.summary)

@Composable
fun SwitchLine(dark: Boolean, title: String, value: Boolean, onChange: (Boolean) -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    Card(colors) {
        Line(colors, title, onClick = { onChange(!value) },
            trailing = { Switch(checked = value, onCheckedChange = onChange, dark = dark) })
    }
}

/** Segmented single choice. */
@Composable
fun Choice(dark: Boolean, options: List<String>, index: Int, onPick: (Int) -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)
            .clip(RoundedCornerShape(20.dp)).background(colors.card).padding(3.dp),
    ) {
        options.forEachIndexed { i, o ->
            Box(
                Modifier.weight(1f).clip(RoundedCornerShape(17.dp))
                    .background(if (i == index) colors.accent else Color.Transparent)
                    .clickable { onPick(i) }.padding(vertical = 9.dp),
                contentAlignment = Alignment.Center,
            ) { Text(text = o, kind = CouiTextKind.ItemValue, color = if (i == index) Color.White else colors.title) }
        }
    }
}

/** Integer stepper with − / + buttons. */
@Composable
fun Stepper(dark: Boolean, title: String, value: Int, range: IntRange, onChange: (Int) -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    Card(colors) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(modifier = Modifier.weight(1f), text = title, kind = CouiTextKind.ItemTitle, color = colors.title)
            Button(onClick = { onChange((value - 1).coerceIn(range)) }, dark = dark, text = "−")
            Text(modifier = Modifier.width(44.dp), text = "$value", kind = CouiTextKind.ItemTitle, color = colors.title,
                textAlign = androidx.compose.ui.text.style.TextAlign.Center)
            Button(onClick = { onChange((value + 1).coerceIn(range)) }, dark = dark, text = "+")
        }
    }
}

@Composable
fun Field(dark: Boolean, value: String, hint: String? = null, onChange: (String) -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    Card(colors) {
        Box(Modifier.padding(16.dp)) {
            if (value.isEmpty() && hint != null) Text(text = hint, kind = CouiTextKind.ItemTitle, color = colors.disabled)
            BasicTextField(
                value = value, onValueChange = onChange, singleLine = true,
                textStyle = TextStyle(fontSize = 16.sp, color = colors.title),
                cursorBrush = SolidColor(colors.accent), modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}
