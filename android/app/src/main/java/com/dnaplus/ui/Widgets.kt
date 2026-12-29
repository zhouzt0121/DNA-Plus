package com.dnaplus.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.itos.coui.button.Button
import com.itos.coui.checkbox.Checkbox
import com.itos.coui.layout.CouiPageColors
import com.itos.coui.layout.CouiPageDefaults
import com.itos.coui.layout.Divider
import com.itos.coui.layout.Group
import com.itos.coui.layout.Item
import com.itos.coui.radiobutton.RadioButton
import com.itos.coui.segmentbutton.SegmentedControl
import com.itos.coui.sheet.BottomSheet
import com.itos.coui.sheet.CouiSheetButton
import com.itos.coui.text.CouiTextKind
import com.itos.coui.text.Text
import com.itos.coui.textfield.TextField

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

/** Selection/create/delete panel built with COUI's controlled bottom sheet. */
@Composable
fun Sheet(
    dark: Boolean,
    visible: MutableState<Boolean>,
    title: String,
    subtitle: String? = null,
    confirm: String = "确认",
    confirmEnabled: Boolean = true,
    onDismiss: () -> Unit,
    onConfirm: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    val colors = CouiPageDefaults.themeColors(dark)
    BottomSheet(
        visible = visible,
        onDismissRequest = onDismiss,
        dark = dark,
        leadingButton = CouiSheetButton(label = "取消", onClick = onDismiss),
        titleContent = {
            Text(text = title, kind = CouiTextKind.SheetTitle, color = colors.title)
        },
        trailingButton = CouiSheetButton(label = confirm, onClick = onConfirm, enabled = confirmEnabled),
    ) {
        if (subtitle != null) {
            Text(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 4.dp),
                text = subtitle,
                kind = CouiTextKind.ItemSummary,
                color = colors.summary,
            )
        }
        content()
    }
}

/** Selectable rows use COUI checkbox/radio visuals and host-owned accessible selection state. */
@Composable
fun CheckList(
    dark: Boolean,
    items: List<Pair<String, String>>,
    selection: SnapshotStateList<String>,
    multi: Boolean,
    searchPlaceholder: String = "搜索名称或类型",
) {
    val colors = CouiPageDefaults.themeColors(dark)
    var query by remember { mutableStateOf("") }
    val filtered = remember(items, query) {
        filterAndRank(items, query) { listOf(it.first, it.second) }
    }
    if (items.size >= 4) {
        SearchField(dark, query, { query = it }, searchPlaceholder)
    }
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(text = "已选 ", kind = CouiTextKind.ItemSummary, color = colors.summary)
        NumberFlow(selection.size, colors.title, fontSize = 13.sp)
        Text(
            text = "  ·  ${filtered.size}/${items.size}",
            kind = CouiTextKind.ItemSummary,
            color = colors.summary,
        )
    }
    if (filtered.isEmpty()) {
        SearchEmpty(dark, query)
        return
    }
    Group(colors = colors) {
        filtered.forEachIndexed { index, (id, label) ->
            val isSelected = id in selection
            if (index > 0) Divider(color = colors.divider)
            Item(
                modifier = Modifier.semantics { selected = isSelected },
                onClick = {
                    val next = selectionAfterTap(selection.toList(), id, multi)
                    selection.clear()
                    selection.addAll(next)
                },
                dark = dark,
                trailing = {
                    if (multi) Checkbox(modifier = Modifier.size(24.dp), checked = isSelected)
                    else RadioButton(selected = isSelected)
                },
            ) {
                Text(text = label, kind = CouiTextKind.ItemTitle, color = colors.title)
            }
        }
    }
}

@Composable
fun Label(colors: CouiPageColors, text: String) =
    Text(modifier = Modifier.padding(start = 32.dp, top = 12.dp, bottom = 4.dp), text = text,
        kind = CouiTextKind.GroupTitle, color = colors.summary)

@Composable
fun SwitchLine(dark: Boolean, title: String, value: Boolean, onChange: (Boolean) -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    Group(colors = colors) {
        Line(colors, title, onClick = { onChange(!value) },
            trailing = { com.itos.coui.switch.Switch(checked = value, onCheckedChange = onChange, dark = dark) })
    }
}

/** COUI's native segmented selector; the host remains the source of truth. */
@Composable
fun Choice(dark: Boolean, options: List<String>, index: Int, onPick: (Int) -> Unit) {
    if (options.isEmpty()) return
    val colors = CouiPageDefaults.themeColors(dark)
    Group(colors = colors) {
        SegmentedControl(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            labels = options,
            selectedIndex = index.coerceIn(options.indices),
            onSelected = onPick,
            dark = dark,
        )
    }
}

/** Integer stepper with COUI buttons and a rolling count. */
@Composable
fun Stepper(dark: Boolean, title: String, value: Int, range: IntRange, onChange: (Int) -> Unit) {
    val colors = CouiPageDefaults.themeColors(dark)
    Group(colors = colors) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(modifier = Modifier.weight(1f), text = title, kind = CouiTextKind.ItemTitle, color = colors.title)
            Button(onClick = { onChange((value - 1).coerceIn(range)) }, dark = dark) {
                Text(text = "−", kind = CouiTextKind.Button)
            }
            NumberFlow(value, colors.title, Modifier.width(44.dp), fontSize = 16.sp)
            Button(onClick = { onChange((value + 1).coerceIn(range)) }, dark = dark) {
                Text(text = "+", kind = CouiTextKind.Button)
            }
        }
    }
}

/** COUI's native input row inside a Group. */
@Composable
fun Field(dark: Boolean, value: String, hint: String? = null, onChange: (String) -> Unit) {
    Group(colors = CouiPageDefaults.themeColors(dark)) {
        TextField(
            modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
            value = value,
            onValueChange = onChange,
            placeholder = hint.orEmpty(),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
        )
    }
}
