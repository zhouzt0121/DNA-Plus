package com.dnaplus.ui

/** Returns the next stable selection for a single- or multi-select list. */
internal fun selectionAfterTap(current: List<String>, id: String, multi: Boolean): List<String> {
    if (!multi) return listOf(id)
    return if (id in current) current.filterNot { it == id } else current + id
}
