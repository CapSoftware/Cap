package so.cap.mobile.features.cap

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.systemBarsIgnoringVisibility
import androidx.compose.foundation.layout.union
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.GraphicsLayerScope
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.Measurable
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.round
import androidx.compose.ui.unit.toOffset
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.toastsStandHere

internal object ViewerSizes {
    val bar = 52.dp
    val timeline = 56.dp
    val strip = 64.dp
    val stripInset = 52.dp
    val stripPictureWidth = 80.dp
    val stripPictureHeight = 46.dp
    val smallestStage = 132.dp
    val fullTimelineInset = 20.dp
}

/**
 * The Cap page. Scrolling the conversation, going full screen and picture in picture all move the
 * same video, so it never has to be handed to another surface and never blinks.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ViewerScaffold(
    viewer: ViewerState,
    aspect: () -> Float,
    inPane: Boolean,
    hasTimeline: Boolean,
    room: Density.(width: Int) -> Float,
    bar: @Composable () -> Unit,
    stage: @Composable () -> Unit,
    timeline: @Composable () -> Unit,
    strip: @Composable () -> Unit,
    feed: @Composable () -> Unit,
    composer: @Composable () -> Unit,
    modifier: Modifier = Modifier,
) {
    val window = LocalWindowInfo.current.containerSize
    val bars = WindowInsets.systemBarsIgnoringVisibility.union(WindowInsets.displayCutout)
    val keyboard = WindowInsets.ime
    val navy = CapTheme.colors.viewer
    val canvas = CapTheme.colors.canvas
    var origin by remember { mutableStateOf(Offset.Zero) }
    Layout(
        contents =
            listOf(
                { Box { feed() } },
                { Box(Modifier.toastsStandHere()) { composer() } },
                { Box(Modifier.background(canvas)) },
                { Box(Modifier.background(navy)) },
                { Box(Modifier.background(navy)) },
                { Box { bar() } },
                { Box { strip() } },
                { Box(Modifier.background(Color.Black)) },
                { Box { stage() } },
                { Box { timeline() } },
            ),
        modifier =
            modifier.background(canvas).onGloballyPositioned { origin = it.positionInWindow() },
    ) { slots, constraints ->
        val width = constraints.maxWidth
        val height = constraints.maxHeight
        val top = if (inPane) 0 else bars.getTop(this)
        val bottom = if (inPane) 0 else bars.getBottom(this)
        val typing = keyboard.getBottom(this)
        val covered = if (inPane) 0 else max(typing, bottom)
        val ratio = aspect()
        val feedWidth = ViewerGeometry.besideWidth(width.toFloat(), height.toFloat(), density)
        val geometry =
            geometry(
                width,
                height + if (inPane) typing else 0,
                top,
                bottom,
                ratio,
                feedWidth,
                hasTimeline,
                room(width),
            )
        viewer.range = geometry.range
        viewer.openWidth = geometry.openPicture().width
        viewer.openBeside = viewer.openWidth < geometry.stageWidth - 1f
        viewer.openTop = (bars.getTop(this) + ViewerSizes.bar.roundToPx()).toFloat()
        val feedLeft = (width - geometry.feedWidth).roundToInt().takeIf { geometry.isBeside } ?: 0
        // Under an open video the list ends at the composer, so nothing hides behind it. Once the
        // video moves the list takes its full height, and shrinking never measures it again.
        val feedTop =
            when {
                geometry.isBeside -> top
                viewer.isOpen -> geometry.openHeight.roundToInt()
                else -> geometry.shrunkHeight.roundToInt()
            }
        val column = Constraints(maxWidth = width - feedLeft)
        val field = slots[1].one().measure(column)
        val feedHeight = (height - feedTop - field.height - covered).coerceAtLeast(0)
        val floor =
            slots[2].one().measure(Constraints.fixed(width - feedLeft, field.height + covered))
        val talk = slots[0].one().measure(Constraints.fixed(width - feedLeft, feedHeight))
        val headerWidth = geometry.stageWidth.roundToInt()
        val header =
            slots[3].one().measure(Constraints.fixed(headerWidth, geometry.openHeight.roundToInt()))
        // One window has one colour of status icons, so what is behind them is navy all along.
        val statusBar = slots[4].one().measure(Constraints.fixed(width, top))
        val barRow =
            slots[5].one().measure(Constraints.fixed(headerWidth, ViewerSizes.bar.roundToPx()))
        val stripRow =
            slots[6].one().measure(Constraints.fixed(headerWidth, ViewerSizes.strip.roundToPx()))
        val full = viewer.isFull
        val stageWidth = if (full) window.width else headerWidth
        val stageHeight = if (full) window.height else geometry.stageHeight.roundToInt()
        val backdrop = slots[7].one().measure(Constraints.fixed(window.width, window.height))
        val picture = slots[8].one().measure(Constraints.fixed(stageWidth, stageHeight))
        val inset =
            if (full) {
                ViewerSizes.fullTimelineInset.roundToPx() +
                    max(
                        bars.getLeft(this, LayoutDirection.Ltr),
                        bars.getRight(this, LayoutDirection.Ltr),
                    )
            } else 0
        val fullBottom = max(bars.getBottom(this), ViewerSizes.fullTimelineInset.roundToPx() / 2)
        val track =
            slots[9]
                .one()
                .measure(Constraints.fixedWidth((stageWidth - inset * 2).coerceAtLeast(0)))
        val own = ViewerGeometry.fitted(ratio, stageWidth.toFloat(), stageHeight.toFloat())
        val open = geometry.openPicture()
        val small = geometry.stripPicture(layoutDirection == LayoutDirection.Rtl)
        val whole = ViewerGeometry.fitted(ratio, window.width.toFloat(), window.height.toFloat())
        layout(width, height) {
            val headerBottom = geometry.headerHeight(viewer.shrunk).roundToInt()
            talk.placeRelative(feedLeft, if (geometry.isBeside) feedTop else headerBottom)
            floor.placeRelative(feedLeft, height - floor.height)
            field.placeRelative(feedLeft, height - covered - field.height)
            header.placeRelative(0, headerBottom - header.height)
            statusBar.place(0, 0)
            barRow.placeRelativeWithLayer(0, top) {
                translationY = (ViewerSizes.strip - ViewerSizes.bar).toPx() / 2f * viewer.shrunk
                alpha = (1f - viewer.fullness * 4f).coerceIn(0f, 1f)
            }
            if (viewer.showsStrip) {
                stripRow.placeRelativeWithLayer(0, top) {
                    alpha = ((viewer.shrunk - 0.6f) / 0.4f).coerceIn(0f, 1f)
                }
            }
            val shift = -origin
            backdrop.placeWithLayer(0, 0) {
                translationX = shift.x
                translationY = shift.y
                alpha = viewer.fullness
            }
            // Placed where it rests, not moved there by the layer: a shared element is only told
            // about placement, and would fly to the wrong spot.
            val rest = (open.topLeft - own.topLeft).round()
            picture.placeWithLayer(rest) {
                val inline = lerp(open, small, viewer.shrunk)
                val target = lerp(inline, whole.translate(shift), viewer.fullness)
                move(own, target.translate(-rest.toOffset()))
            }
            val timelineTop =
                if (full) {
                    window.height - track.height - fullBottom
                } else if (geometry.isBeside) {
                    (geometry.stageTop + geometry.stageHeight).roundToInt()
                } else {
                    headerBottom - track.height
                }
            // Seen or not, a placed timeline takes the taps meant for the strip under it.
            if (viewer.showsTimeline)
                track.placeWithLayer(inset, timelineTop) {
                    if (full) {
                        translationX = shift.x
                        translationY = shift.y
                        alpha =
                            viewer.controlsAlpha *
                                ((viewer.fullness - 0.7f) / 0.3f).coerceIn(0f, 1f)
                    } else {
                        alpha =
                            (1f - viewer.shrunk / TIMELINE_GONE).coerceIn(0f, 1f) *
                                (1f - viewer.fullness * 4f).coerceIn(0f, 1f)
                    }
                }
        }
    }
}

private fun List<Measurable>.one() = single()

private fun GraphicsLayerScope.move(from: Rect, to: Rect) {
    val factor = if (from.width > 0f) to.width / from.width else 1f
    transformOrigin = TransformOrigin(0f, 0f)
    if (abs(factor - 1f) < 0.001f) {
        translationX = (to.left - from.left).roundToInt().toFloat()
        translationY = (to.top - from.top).roundToInt().toFloat()
    } else {
        scaleX = factor
        scaleY = factor
        translationX = to.left - from.left * factor
        translationY = to.top - from.top * factor
    }
}

private fun Density.geometry(
    width: Int,
    height: Int,
    top: Int,
    bottom: Int,
    aspect: Float,
    feedWidth: Float,
    hasTimeline: Boolean,
    room: Float,
) =
    ViewerGeometry(
        width = width.toFloat(),
        height = height.toFloat(),
        top = top.toFloat(),
        bottom = bottom.toFloat(),
        aspect = aspect,
        bar = ViewerSizes.bar.toPx(),
        timeline = if (hasTimeline) ViewerSizes.timeline.toPx() else 0f,
        strip = ViewerSizes.strip.toPx(),
        stripInset = ViewerSizes.stripInset.toPx(),
        stripPictureWidth = ViewerSizes.stripPictureWidth.toPx(),
        stripPictureHeight = ViewerSizes.stripPictureHeight.toPx(),
        room = room,
        smallestStage = ViewerSizes.smallestStage.toPx(),
        feedWidth = feedWidth,
    )
