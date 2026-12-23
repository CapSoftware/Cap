package so.cap.mobile.designsystem

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.ScrollableState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.MutableWindowInsets
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.exclude
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.onConsumedWindowInsetsChanged
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

@Composable
fun CapTopBar(
    title: String,
    onBack: (() -> Unit)?,
    modifier: Modifier = Modifier,
    backLabel: String = stringResource(R.string.navigate_back),
    large: Boolean = false,
    scrollState: ScrollableState? = null,
    windowInsets: WindowInsets =
        WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
    actions: @Composable RowScope.() -> Unit = {},
) {
    val collapse = remember { TopBarCollapse() }
    val canvas = CapTheme.colors.canvas
    val hairline = CapTheme.colors.hairline
    Layout(
        modifier =
            modifier
                .fillMaxWidth()
                .drawBehind {
                    val offset = scrollState.offsetPx()
                    val height = size.height - offset.coerceAtMost(collapse.range)
                    drawRect(canvas, size = Size(size.width, height))
                    val alpha = ((offset - collapse.range) / HAIRLINE_FADE.toPx()).coerceIn(0f, 1f)
                    if (alpha > 0f) {
                        val stroke = CapTheme.hairline.toPx()
                        drawRect(
                            hairline,
                            topLeft = Offset(0f, height - stroke),
                            size = Size(size.width, stroke),
                            alpha = alpha,
                        )
                    }
                }
                .windowInsetsPadding(windowInsets),
        content = {
            Row(
                Modifier.fillMaxWidth()
                    .defaultMinSize(minHeight = BAR_HEIGHT)
                    .padding(horizontal = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (onBack == null) Spacer(Modifier.width(CapTheme.compactMargin - 4.dp))
                else CapIconButton(CapIcons.Back, backLabel, onBack)
                Text(
                    text = title,
                    modifier =
                        Modifier.weight(1f)
                            .padding(horizontal = 4.dp)
                            .then(
                                if (large) {
                                    Modifier.graphicsLayer {
                                            val shown =
                                                collapse.compactTitleAlpha(scrollState.offsetPx())
                                            alpha = shown
                                            translationY = (1f - shown) * 6.dp.toPx()
                                        }
                                        .clearAndSetSemantics {}
                                } else {
                                    Modifier.semantics { heading() }
                                }
                            ),
                    style = if (large) CapType.rowTitle else CapType.heading,
                    color = CapTheme.colors.onCanvas,
                    maxLines = if (large) 1 else 2,
                    overflow = TextOverflow.Ellipsis,
                )
                actions()
            }
            if (large) {
                Box(Modifier.fillMaxWidth().clipToBounds()) {
                    Text(
                        text = title,
                        modifier =
                            Modifier.graphicsLayer {
                                    val offset = scrollState.offsetPx()
                                    translationY = -offset.coerceAtMost(collapse.range)
                                    alpha = collapse.largeTitleAlpha(offset)
                                }
                                .padding(
                                    start = CapTheme.compactMargin,
                                    top = 4.dp,
                                    end = CapTheme.compactMargin,
                                    bottom = 20.dp,
                                )
                                .semantics { heading() },
                        style = CapType.opening,
                        color = CapTheme.colors.onCanvas,
                    )
                }
            }
        },
    ) { measurables, constraints ->
        val row = measurables[0].measure(constraints.copy(minHeight = 0))
        val largeTitle = measurables.getOrNull(1)?.measure(constraints.copy(minHeight = 0))
        collapse.range = (largeTitle?.height ?: 0).toFloat()
        layout(constraints.maxWidth, row.height + (largeTitle?.height ?: 0)) {
            largeTitle?.place(0, row.height)
            row.place(0, 0)
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun CapScreen(
    title: String,
    onBack: (() -> Unit)?,
    modifier: Modifier = Modifier,
    backLabel: String = stringResource(R.string.navigate_back),
    large: Boolean = false,
    scrollState: ScrollableState? = null,
    actions: @Composable RowScope.() -> Unit = {},
    content: @Composable (PaddingValues) -> Unit,
) {
    val safe = WindowInsets.safeDrawing
    // What a parent has already padded for, a side camera beside a pane say, isn't padded twice.
    val remaining = remember(safe) { MutableWindowInsets(safe) }
    val insets = remaining.asPaddingValues()
    val direction = LocalLayoutDirection.current
    Box(
        modifier
            .fillMaxSize()
            .onConsumedWindowInsetsChanged { remaining.insets = safe.exclude(it) }
            .background(CapTheme.colors.canvas)
    ) {
        SubcomposeLayout(Modifier.fillMaxSize()) { constraints ->
            val bar =
                subcompose(ScreenSlot.Bar) {
                        CapTopBar(
                            title = title,
                            onBack = onBack,
                            backLabel = backLabel,
                            large = large,
                            scrollState = scrollState,
                            actions = actions,
                        )
                    }
                    .single()
                    .measure(Constraints(maxWidth = constraints.maxWidth))
            val padding =
                PaddingValues(
                    start = insets.calculateStartPadding(direction),
                    top = bar.height.toDp(),
                    end = insets.calculateEndPadding(direction),
                    bottom = insets.calculateBottomPadding() + 24.dp,
                )
            val body =
                subcompose(ScreenSlot.Content) { Box(Modifier.fillMaxSize()) { content(padding) } }
                    .single()
                    .measure(constraints)
            layout(constraints.maxWidth, constraints.maxHeight) {
                body.place(0, 0)
                bar.place(0, 0)
            }
        }
    }
}

private enum class ScreenSlot {
    Bar,
    Content,
}

private class TopBarCollapse {
    var range = 0f

    fun compactTitleAlpha(offset: Float): Float =
        if (range <= 0f) 0f else ((offset / range - 0.5f) / 0.3f).coerceIn(0f, 1f)

    fun largeTitleAlpha(offset: Float): Float =
        if (range <= 0f) 1f else 1f - ((offset / range - 0.35f) / 0.4f).coerceIn(0f, 1f)
}

private fun ScrollableState?.offsetPx(): Float =
    when (this) {
        null -> 0f
        is ScrollState -> value.toFloat()
        is LazyListState ->
            if (firstVisibleItemIndex > 0) SCROLLED_AWAY else firstVisibleItemScrollOffset.toFloat()
        is LazyGridState ->
            if (firstVisibleItemIndex > 0) SCROLLED_AWAY else firstVisibleItemScrollOffset.toFloat()
        else -> if (canScrollBackward) SCROLLED_AWAY else 0f
    }

private val BAR_HEIGHT = 56.dp
private val HAIRLINE_FADE = 12.dp
private const val SCROLLED_AWAY = 100_000f
