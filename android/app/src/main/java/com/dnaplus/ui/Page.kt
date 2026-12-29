package com.dnaplus.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import com.dnaplus.R
import com.itos.coui.icon.Icon
import com.itos.coui.layout.CouiPageDefaults
import com.itos.coui.layout.Scaffold
import com.itos.coui.layout.rememberCouiImeInsets
import com.itos.coui.scroll.couiVerticalScroll
import com.itos.coui.topappbar.CouiTopAppBarDefaults
import com.itos.coui.topappbar.LargeTopAppBar
import com.itos.coui.topappbar.TopAppBarButton
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import com.itos.coui.theme.LocalCouiContentColor
import com.itos.coui.theme.LocalCouiTextStyle
import androidx.compose.ui.text.style.TextOverflow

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
                // BasicText with LocalCouiTextStyle inherits the style LargeTopAppBar provides (HomeTitle, 40sp); the bar itself
                // scales it down to the 18sp toolbar size when collapsed. A fixed TopBar kind (18sp)
                // would be scaled a second time and end up ~8sp.
                title = {
                    val titleStyle = LocalCouiTextStyle.current
                    CompositionLocalProvider(LocalCouiContentColor provides colors.title) {
                        BasicText(
                            text = title,
                            style = titleStyle.copy(color = colors.title),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                },
                navigationIcon = {
                    if (onBack != null) {
                        TopAppBarButton(onClick = onBack) {
                            Icon(
                                painter = painterResource(R.drawable.coui_back_outlined),
                                contentDescription = "返回",
                            )
                        }
                    }
                },
                scrollBehavior = behavior,
                dark = dark,
                colors = CouiTopAppBarDefaults.colors(titleColor = colors.title, dark = dark),
            )
        },
    ) { inner ->
        val padding = remember(behavior, inner, density) { behavior.state.contentPadding(inner, density) }
        // The bar inset stays outside the scroll viewport, so scrolled content is clipped at the
        // current bottom edge of the (collapsing) title bar instead of sliding underneath it.
        Column(
            Modifier.fillMaxSize().padding(padding).consumeWindowInsets(inner)
                .windowInsetsPadding(rememberCouiImeInsets())
                .couiVerticalScroll(scrollState)
                .padding(bottom = CouiPageDefaults.groupSpacing),
            content = content,
        )
    }
}
