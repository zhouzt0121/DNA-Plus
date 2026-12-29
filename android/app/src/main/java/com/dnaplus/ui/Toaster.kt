package com.dnaplus.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

class Toaster {
    internal val items = mutableStateListOf<ToastItem>()
    private var nextId by mutableLongStateOf(1L)

    fun show(message: String, kind: ToastKind = ToastKind.Info, durationMs: Long = TOAST_DURATION_MS, key: String? = null) {
        val item = ToastItem(nextId++, key, message, kind, if (kind == ToastKind.Loading) Long.MAX_VALUE else durationMs)
        val updated = upsertToast(items.toList(), item)
        items.clear()
        items.addAll(updated)
    }

    fun loading(key: String, message: String) = show(message, ToastKind.Loading, key = key)
    fun success(key: String, message: String) = show(message, ToastKind.Success, key = key)
    fun error(key: String, message: String) = show(message, ToastKind.Error, durationMs = 4500L, key = key)
    fun dismiss(id: Long) {
        val updated = dismissToast(items.toList(), id)
        items.clear()
        items.addAll(updated)
    }
}

@Composable
fun rememberToaster(): Toaster = remember { Toaster() }

@Composable
fun ToastHost(toaster: Toaster, dark: Boolean, modifier: Modifier = Modifier) {
    val reduce = rememberReduceMotion()
    var expanded by remember { mutableStateOf(false) }
    Box(modifier.fillMaxSize().navigationBarsPadding(), contentAlignment = Alignment.BottomCenter) {
        toaster.items.forEachIndexed { storedIndex, item ->
            val front = stackedToastIndex(storedIndex, toaster.items.size)
            ToastCard(
                item = item,
                dark = dark,
                frontIndex = front,
                expanded = expanded,
                reduceMotion = reduce,
                onExpand = { expanded = it },
                onDismiss = { toaster.dismiss(item.id) },
            )
        }
    }
}

@Composable
private fun ToastCard(
    item: ToastItem,
    dark: Boolean,
    frontIndex: Int,
    expanded: Boolean,
    reduceMotion: Boolean,
    onExpand: (Boolean) -> Unit,
    onDismiss: () -> Unit,
) {
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()
    val offsetX = remember(item.id) { Animatable(0f) }
    val appear = remember(item.id) { Animatable(if (reduceMotion) 1f else 0f) }
    LaunchedEffect(item.id, reduceMotion) {
        if (reduceMotion) appear.snapTo(1f) else appear.animateTo(1f, motionSpring(false))
    }
    LaunchedEffect(item.id, item.kind, item.message) {
        if (item.durationMs != Long.MAX_VALUE) {
            delay(item.durationMs)
            onDismiss()
        }
    }
    val bg = when (item.kind) {
        ToastKind.Error -> if (dark) Color(0xFF5A1F1F) else Color(0xFFFFE8E6)
        ToastKind.Success -> if (dark) Color(0xFF1C3B28) else Color(0xFFE5F6EA)
        ToastKind.Loading -> if (dark) Color(0xFF243044) else Color(0xFFE8F0FF)
        ToastKind.Info -> if (dark) Color(0xFF2C2C2E) else Color(0xF2FFFFFF)
    }
    val fg = if (dark) Color(0xFFF2F2F7) else Color(0xFF1C1C1E)
    val stackY = with(density) { toastStackOffsetDp(frontIndex, expanded).dp.toPx() }
    Box(
        Modifier
            .padding(horizontal = 16.dp, vertical = 16.dp)
            .offset { IntOffset(offsetX.value.roundToInt(), ((1f - appear.value) * 28f - stackY).roundToInt()) }
            .scale(toastStackScale(frontIndex, expanded) * (0.96f + 0.04f * appear.value))
            .widthIn(max = 420.dp)
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(bg)
            .semantics { liveRegion = LiveRegionMode.Polite }
            .pointerInput(item.id) {
                val tracker = VelocityTracker()
                detectHorizontalDragGestures(
                    onDragStart = {
                        onExpand(true)
                        tracker.resetTracking()
                    },
                    onHorizontalDrag = { change, drag ->
                        change.consume()
                        tracker.addPosition(change.uptimeMillis, change.position)
                        scope.launch { offsetX.snapTo(offsetX.value + drag) }
                    },
                    onDragEnd = {
                        val velocity = tracker.calculateVelocity().x
                        val threshold = with(density) { 72.dp.toPx() }
                        if (shouldDismissSwipe(offsetX.value, velocity, threshold, 900f)) {
                            scope.launch {
                                val dest = if (offsetX.value + velocity >= 0f) 800f else -800f
                                if (reduceMotion) offsetX.snapTo(dest) else offsetX.animateTo(dest, motionSpring(false))
                                onDismiss()
                            }
                        } else {
                            scope.launch { offsetX.animateTo(0f, motionSpring(reduceMotion)) }
                        }
                        onExpand(false)
                    },
                    onDragCancel = {
                        scope.launch { offsetX.animateTo(0f, motionSpring(reduceMotion)) }
                        onExpand(false)
                    },
                )
            }
            .padding(horizontal = 16.dp, vertical = 14.dp),
        contentAlignment = Alignment.CenterStart,
    ) {
        BasicText(
            text = item.message,
            style = TextStyle(color = fg, fontSize = 15.sp, fontWeight = FontWeight.Medium),
        )
    }
}
