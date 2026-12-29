package com.dnaplus.ui

import android.content.Context
import android.provider.Settings
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext

/** System animator scale; `0` means the user asked for reduced motion. */
fun animatorDurationScale(context: Context): Float =
    Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)

fun reduceMotionEnabled(scale: Float): Boolean = scale == 0f

@Composable
fun rememberReduceMotion(): Boolean {
    val context = LocalContext.current
    return remember(context) { reduceMotionEnabled(animatorDurationScale(context)) }
}

/** Interruptible spring in the 150–350 ms range. Snaps when reduced motion is on. */
fun <T> motionSpring(reduceMotion: Boolean, stiffness: Float = 420f): FiniteAnimationSpec<T> =
    if (reduceMotion) snap()
    else spring(dampingRatio = 0.86f, stiffness = stiffness)

fun <T> motionSpringSoft(reduceMotion: Boolean): FiniteAnimationSpec<T> =
    motionSpring(reduceMotion, stiffness = Spring.StiffnessMediumLow)
