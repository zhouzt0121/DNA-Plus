package com.dnaplus.ui

/** Place-aligned digits, most significant first, so layout can grow without jumping units. */
internal fun digitsOf(value: Long): List<Int> {
    val n = kotlin.math.abs(value)
    if (n == 0L) return listOf(0)
    val out = ArrayList<Int>()
    var rest = n
    while (rest > 0) {
        out.add((rest % 10).toInt())
        rest /= 10
    }
    return out.asReversed()
}

internal fun rollDirection(previous: Long, next: Long): Int = when {
    next > previous -> 1
    next < previous -> -1
    else -> 0
}

/** Signed steps a digit should travel when rolling from [from] to [to] in [direction]. */
internal fun digitTravel(from: Int, to: Int, direction: Int): Int {
    if (from == to) return 0
    val dir = if (direction == 0) {
        val up = (to - from + 10) % 10
        val down = (from - to + 10) % 10
        if (up <= down) 1 else -1
    } else direction
    return if (dir > 0) (to - from + 10) % 10 else -((from - to + 10) % 10)
}
