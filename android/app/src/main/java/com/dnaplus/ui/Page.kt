package com.dnaplus.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import com.itos.coui.layout.CouiPageDefaults
import com.itos.coui.layout.Scaffold
import com.itos.coui.scroll.couiVerticalScroll
import com.itos.coui.shape.CouiShape
import com.itos.coui.text.CouiTextKind
import com.itos.coui.text.Text
import com.itos.coui.topappbar.CouiTopAppBarDefaults
import com.itos.coui.topappbar.LargeTopAppBar

/** COUI page: large collapsing title, optional back button, scrolling column body. */
@Composable
fun Page(
    title: String,
    dark: Boolean,
    onBack: (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val colors = CouiPageDefaults.themeColors(dark)
    val scrollState = rememberScrollState()
    val behavior = CouiTopAppBarDefaults.exitUntilCollapsedScrollBehavior(canScroll = { scrollState.maxValue > 0 })
    val density = LocalDensity.current
    Scaffold(
        modifier = Modifier.fillMaxSize().nestedScroll(behavior.nestedScrollConnection),
        containerColor = colors.background,
        topBar = {
            LargeTopAppBar(
                title = { Text(text = title, kind = CouiTextKind.TopBar, color = colors.title, maxLines = 1) },
                navigationIcon = {
                    if (onBack != null) {
                        val source = remember { MutableInteractionSource() }
                        Box(
                            Modifier.size(48.dp).clip(CouiShape(24.dp, 2f))
                                .clickable(source, indication = null, role = Role.Button, onClick = onBack),
                            contentAlignment = Alignment.Center,
                        ) { Text(text = "‹", kind = CouiTextKind.TopBar, color = colors.title) }
                    }
                },
                scrollBehavior = behavior,
                dark = dark,
                colors = CouiTopAppBarDefaults.colors(titleColor = colors.title, dark = dark),
            )
        },
    ) { inner ->
        val padding = remember(behavior, inner, density) { behavior.state.contentPadding(inner, density) }
        Column(
            Modifier.fillMaxSize().couiVerticalScroll(scrollState)
                .padding(padding).consumeWindowInsets(inner)
                .padding(bottom = CouiPageDefaults.groupSpacing),
            content = content,
        )
    }
}
