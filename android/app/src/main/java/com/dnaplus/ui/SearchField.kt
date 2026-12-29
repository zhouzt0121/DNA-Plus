package com.dnaplus.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.itos.coui.layout.CouiPageDefaults

/**
 * Apple HIG search field: leading search mark, live query, clear button,
 * and a cancel action that restores the unfocused empty state.
 */
@Composable
fun SearchField(
    dark: Boolean,
    query: String,
    onQueryChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    onSearch: () -> Unit = {},
    onCancel: () -> Unit = {},
) {
    val colors = CouiPageDefaults.themeColors(dark)
    val reduce = rememberReduceMotion()
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    var focused by remember { mutableStateOf(false) }
    val showCancel = focused || query.isNotEmpty()
    Row(
        modifier = modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            Modifier.weight(1f).clip(RoundedCornerShape(12.dp))
                .background(if (dark) Color(0xFF2A2A2A) else Color(0x147F7F7F))
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            BasicText("⌕", style = TextStyle(color = colors.summary, fontSize = 16.sp))
            Box(Modifier.weight(1f)) {
                if (query.isEmpty()) {
                    BasicText(placeholder, style = TextStyle(color = colors.summary, fontSize = 16.sp), maxLines = 1)
                }
                BasicTextField(
                    value = query,
                    onValueChange = onQueryChange,
                    modifier = Modifier.fillMaxWidth().onFocusChanged { focused = it.isFocused }
                        .semantics { contentDescription = placeholder },
                    singleLine = true,
                    textStyle = TextStyle(color = colors.title, fontSize = 16.sp),
                    cursorBrush = SolidColor(colors.accent),
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(onSearch = {
                        keyboard?.hide()
                        onSearch()
                    }),
                )
            }
            AnimatedVisibility(
                visible = query.isNotEmpty(),
                enter = if (reduce) fadeIn(motionSpring(true)) else fadeIn(motionSpring(false)) + scaleIn(motionSpring(false)),
                exit = if (reduce) fadeOut(motionSpring(true)) else fadeOut(motionSpring(false)) + scaleOut(motionSpring(false)),
            ) {
                Box(
                    Modifier.size(22.dp).clip(CircleShape)
                        .background(colors.summary.copy(alpha = 0.24f))
                        .clickable { onQueryChange("") }
                        .semantics { contentDescription = "清除搜索" },
                    contentAlignment = Alignment.Center,
                ) {
                    BasicText("×", style = TextStyle(color = colors.title, fontSize = 14.sp))
                }
            }
        }
        AnimatedVisibility(
            visible = showCancel,
            enter = fadeIn(motionSpring(reduce)),
            exit = fadeOut(motionSpring(reduce)),
        ) {
            BasicText(
                text = "取消",
                modifier = Modifier.clickable {
                    onQueryChange("")
                    focus.clearFocus()
                    keyboard?.hide()
                    onCancel()
                }.padding(vertical = 8.dp, horizontal = 4.dp)
                    .semantics { contentDescription = "取消搜索" },
                style = TextStyle(color = colors.accent, fontSize = 16.sp),
            )
        }
    }
}

@Composable
fun SearchEmpty(dark: Boolean, query: String) {
    val colors = CouiPageDefaults.themeColors(dark)
    Column(Modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 16.dp)) {
        BasicText(
            text = if (query.isBlank()) "没有可显示的项目" else "没有匹配“$query”的结果",
            style = TextStyle(color = colors.summary, fontSize = 14.sp),
        )
    }
}
