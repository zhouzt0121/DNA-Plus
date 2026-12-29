package com.dnaplus.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MotionUiTest {
    @Test
    fun reduceMotionOnlyWhenAnimatorScaleIsZero() {
        assertTrue(reduceMotionEnabled(0f))
        assertFalse(reduceMotionEnabled(1f))
        assertFalse(reduceMotionEnabled(0.5f))
    }

    @Test
    fun searchRanksPrefixAheadOfSubstringAndKeepsStableTies() {
        val items = listOf("vendor", "system", "system_ext", "odm")
        assertEquals(listOf("system", "system_ext"), filterAndRank(items, "sys") { listOf(it) })
        assertEquals(listOf("vendor"), filterAndRank(items, "endo") { listOf(it) })
        assertEquals(items, filterAndRank(items, "  ") { listOf(it) })
    }

    @Test
    fun recentQueriesMoveTheLatestTermToTheFront() {
        assertEquals(listOf("boot", "system"), rememberRecentQueries(listOf("system", "boot"), "boot"))
    }

    @Test
    fun toastStackKeepsNewestAndUpdatesPromiseKeys() {
        val first = ToastItem(1, "job", "running", ToastKind.Loading, Long.MAX_VALUE)
        val second = ToastItem(2, null, "saved", ToastKind.Success, 3500)
        val updated = upsertToast(upsertToast(emptyList(), first), second)
        val finished = upsertToast(updated, ToastItem(3, "job", "done", ToastKind.Success, 3500))
        assertEquals(listOf("saved", "done"), finished.map { it.message })
        assertEquals(0, stackedToastIndex(finished.lastIndex, finished.size))
        assertTrue(shouldDismissSwipe(90f, 0f, 72f, 900f))
        assertTrue(shouldDismissSwipe(10f, 1200f, 72f, 900f))
        assertFalse(shouldDismissSwipe(10f, 100f, 72f, 900f))
    }

    @Test
    fun numberFlowDigitsAndRollDirectionFollowTheValueTrend() {
        assertEquals(listOf(1, 0, 2), digitsOf(102))
        assertEquals(listOf(0), digitsOf(0))
        assertEquals(1, rollDirection(8, 12))
        assertEquals(-1, rollDirection(12, 8))
        assertEquals(1, digitTravel(9, 0, 1))
        assertEquals(-1, digitTravel(0, 9, -1))
    }

    @Test
    fun confirmLabelShowsTheSelectedCount() {
        assertEquals("确认", confirmLabel(0))
        assertEquals("确认 3", confirmLabel(3))
    }
}
