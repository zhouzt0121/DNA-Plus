package com.dnaplus.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class SelectionTest {
    @Test
    fun multiSelectAddsAndRemovesWithoutReorderingOtherItems() {
        assertEquals(listOf("system", "vendor"), selectionAfterTap(listOf("system"), "vendor", multi = true))
        assertEquals(listOf("system", "product"), selectionAfterTap(listOf("system", "vendor", "product"), "vendor", multi = true))
    }

    @Test
    fun singleSelectReplacesCurrentSelection() {
        assertEquals(listOf("product"), selectionAfterTap(listOf("system"), "product", multi = false))
    }

    @Test
    fun tappingAlreadySelectedSingleItemKeepsItSelected() {
        assertEquals(listOf("system"), selectionAfterTap(listOf("system"), "system", multi = false))
    }
}
