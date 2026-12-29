package com.dnaplus.ui

/**
 * cmdk-style ranking: exact, prefix, token prefix, then substring.
 * Empty queries keep the original order.
 */
internal fun matchScore(query: String, vararg fields: String): Int {
    val q = query.trim().lowercase()
    if (q.isEmpty()) return 1
    var best = 0
    for (field in fields) {
        val text = field.lowercase()
        val score = when {
            text == q -> 400
            text.startsWith(q) -> 300
            text.split(TOKEN).any { it.startsWith(q) } -> 200
            text.contains(q) -> 100
            else -> 0
        }
        if (score > best) best = score
    }
    return best
}

internal fun <T> filterAndRank(items: List<T>, query: String, fields: (T) -> List<String>): List<T> {
    if (query.isBlank()) return items
    return items.mapIndexedNotNull { index, item ->
        val score = matchScore(query, *fields(item).toTypedArray())
        if (score > 0) Triple(score, index, item) else null
    }.sortedWith(compareByDescending<Triple<Int, Int, T>> { it.first }.thenBy { it.second })
        .map { it.third }
}

internal fun rememberRecentQueries(history: List<String>, query: String, limit: Int = 6): List<String> {
    val trimmed = query.trim()
    if (trimmed.isEmpty()) return history.take(limit)
    val next = listOf(trimmed) + history.filterNot { it.equals(trimmed, ignoreCase = true) }
    return next.take(limit)
}

private val TOKEN = Regex("[\\s_./\\-]+")
