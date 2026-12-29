package com.dnaplus.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.sp
import kotlin.math.roundToInt

/**
 * NumberFlow-style rolling counter. Digits spin in the direction of the value
 * change, stay tabular, and snap when reduced motion is enabled.
 */
@Composable
fun NumberFlow(
    value: Long,
    color: Color,
    modifier: Modifier = Modifier,
    prefix: String = "",
    suffix: String = "",
    fontSize: TextUnit = 16.sp,
    style: TextStyle = TextStyle(fontSize = fontSize, fontFamily = FontFamily.SansSerif, fontFeatureSettings = "tnum"),
) {
    val reduce = rememberReduceMotion()
    var previous by remember { mutableLongStateOf(value) }
    val direction = rollDirection(previous, value)
    LaunchedEffect(value) { previous = value }
    val digits = digitsOf(value)
    val label = buildString {
        append(prefix)
        append(value)
        append(suffix)
    }
    Row(
        modifier = modifier.semantics { contentDescription = label },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        if (prefix.isNotEmpty()) BasicText(prefix, style = style.copy(color = color))
        digits.forEachIndexed { index, digit ->
            DigitReel(
                digit = digit,
                direction = direction,
                reduceMotion = reduce,
                color = color,
                style = style,
                place = digits.size - index,
            )
        }
        if (suffix.isNotEmpty()) BasicText(suffix, style = style.copy(color = color))
    }
}

@Composable
fun NumberFlow(
    value: Int,
    color: Color,
    modifier: Modifier = Modifier,
    prefix: String = "",
    suffix: String = "",
    fontSize: TextUnit = 16.sp,
) = NumberFlow(value.toLong(), color, modifier, prefix, suffix, fontSize)

@Composable
private fun DigitReel(
    digit: Int,
    direction: Int,
    reduceMotion: Boolean,
    color: Color,
    style: TextStyle,
    place: Int,
) {
    val density = LocalDensity.current
    val linePx = with(density) { (style.fontSize.value + 6f).sp.toPx() }
    val reel = remember(place) { Animatable(digit.toFloat()) }
    LaunchedEffect(digit, direction, reduceMotion) {
        val from = reel.value
        val shown = ((from.roundToInt() % 10) + 10) % 10
        val travel = digitTravel(shown, digit, direction)
        val target = from + travel
        if (reduceMotion || travel == 0) reel.snapTo(digit.toFloat())
        else {
            reel.animateTo(target, motionSpring(false, stiffness = 380f))
            reel.snapTo(digit.toFloat())
        }
    }
    val width = with(density) { (style.fontSize.value * 0.72f).sp.toDp() }
    val height = with(density) { linePx.toDp() }
    Box(
        Modifier.width(width).height(height).clipToBounds(),
        contentAlignment = Alignment.Center,
    ) {
        val base = reel.value
        for (n in 0..9) {
            val delta = shortestDelta(base, n.toFloat())
            BasicText(
                text = n.toString(),
                modifier = Modifier.offset { IntOffset(0, (delta * linePx).roundToInt()) },
                style = style.copy(color = color, textAlign = TextAlign.Center, fontFeatureSettings = "tnum"),
            )
        }
    }
}

/** Distance from the reel position to digit [n] on a 0–9 loop. */
private fun shortestDelta(position: Float, n: Float): Float {
    var d = n - position
    while (d > 5f) d -= 10f
    while (d < -5f) d += 10f
    return d
}
