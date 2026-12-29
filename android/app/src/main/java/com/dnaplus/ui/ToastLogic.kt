package com.dnaplus.ui

enum class ToastKind { Info, Loading, Success, Error }

internal data class ToastItem(
    val id: Long,
    val key: String?,
    val message: String,
    val kind: ToastKind,
    val durationMs: Long,
)

/** Newest toast is last so the host can draw it in front of the stack. */
internal fun upsertToast(current: List<ToastItem>, next: ToastItem): List<ToastItem> {
    val without = if (next.key != null) current.filterNot { it.key == next.key } else current
    return (without + next).takeLast(MAX_TOASTS)
}

internal fun dismissToast(current: List<ToastItem>, id: Long): List<ToastItem> =
    current.filterNot { it.id == id }

internal fun dismissToastKey(current: List<ToastItem>, key: String): List<ToastItem> =
    current.filterNot { it.key == key }

/** Front toast is index 0 after reversing the stored newest-last list. */
internal fun stackedToastIndex(storedIndex: Int, size: Int): Int = size - 1 - storedIndex

internal fun toastStackOffsetDp(frontIndex: Int, expanded: Boolean): Float =
    if (expanded) frontIndex * 72f else frontIndex * 12f

internal fun toastStackScale(frontIndex: Int, expanded: Boolean): Float =
    if (expanded) 1f else (1f - frontIndex * 0.05f).coerceAtLeast(0.86f)

internal fun shouldDismissSwipe(distancePx: Float, velocityPx: Float, thresholdPx: Float, velocityThreshold: Float): Boolean =
    kotlin.math.abs(distancePx) >= thresholdPx || kotlin.math.abs(velocityPx) >= velocityThreshold

internal const val MAX_TOASTS = 4
internal const val TOAST_DURATION_MS = 3500L
