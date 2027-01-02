package so.cap.mobile.features.screenshot

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.drag
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.Rgb
import so.cap.kit.Screenshots
import so.cap.kit.coloured
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

@Composable
fun ToolRow(model: ScreenshotEditorModel, modifier: Modifier = Modifier) {
    val haptics = rememberCapHaptics()
    val colors = CapTheme.colors
    val tools = Tool.entries
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val least = 44.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)
        val slot = ((maxWidth - 16.dp) / tools.size).coerceAtMost(88.dp).coerceAtLeast(least)
        val dim = colors.onCanvasSecondary.copy(alpha = UNCHOSEN)
        var last by remember { mutableStateOf(model.tool ?: model.taste.tool) }
        model.tool?.let { last = it }
        val chosen by
            animateFloatAsState(last.ordinal.toFloat(), CapMotion.snappy(), label = "tool")
        val held by
            animateFloatAsState(
                if (model.tool == null) 0f else 1f,
                CapMotion.fade(),
                label = "in hand",
            )
        val row = rememberScrollState()
        Box(
            Modifier.align(Alignment.Center).sideways(row).padding(horizontal = 8.dp).drawBehind {
                val bar = Size(20.dp.toPx(), 2.dp.toPx())
                drawRoundRect(
                    Color.White,
                    Offset(slot.toPx() * (chosen + 0.5f) - bar.width / 2, size.height - bar.height),
                    bar,
                    CornerRadius(bar.height / 2),
                    alpha = held,
                )
            }
        ) {
            Row(Modifier.selectableGroup()) {
                for (tool in tools) {
                    val selected = model.tool == tool
                    val ink by
                        animateColorAsState(
                            if (selected) Color.White else dim,
                            CapMotion.fade(),
                            label = "ink",
                        )
                    Column(
                        Modifier.inView(selected, row)
                            .width(slot)
                            .heightIn(min = 60.dp)
                            .selectable(
                                selected,
                                remember { MutableInteractionSource() },
                                null,
                                role = Role.Tab,
                            ) {
                                if (!selected) haptics.tick()
                                model.choose(tool)
                            }
                            .testTag("screenshot-tool-${tool.name.lowercase()}")
                            .padding(top = 6.dp, bottom = 7.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(5.dp),
                    ) {
                        Icon(
                            painterResource(model.icon(tool)),
                            null,
                            Modifier.size(24.dp),
                            tint = ink,
                        )
                        Text(
                            stringResource(tool.label),
                            color = ink,
                            style = CapType.label,
                            maxLines = 1,
                            softWrap = false,
                        )
                    }
                }
            }
        }
    }
}

private fun ScreenshotEditorModel.icon(tool: Tool): Int =
    when (tool) {
        Tool.CROP -> CapIcons.Crop
        Tool.FRAME -> CapIcons.Frame
        else -> (taste.kind(tool) ?: MarkKind.ARROW).icon
    }

/** One line for the tool in hand. Its height never changes, so the picture never moves for it. */
@Composable
fun OptionLine(model: ScreenshotEditorModel, modifier: Modifier = Modifier) {
    val kind = model.kind
    val tool = kind?.let(Tool::of)
    val kinds = tool?.kinds.orEmpty()
    var inks by remember(tool, model.selected) { mutableStateOf(kinds.size == 1) }
    if (kinds.size > 1 && kinds.none { it.type.coloured || it.type.size != null } && inks)
        inks = false
    AnimatedContent(
        tool to inks,
        modifier.fillMaxWidth().heightIn(min = 48.dp),
        transitionSpec = { fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade()) },
        contentAlignment = Alignment.Center,
        label = "options",
    ) { (shown, colours) ->
        if (shown == null || kind == null)
            Text(
                stringResource(R.string.screenshot_nothing_in_hand),
                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                color = CapTheme.colors.onCanvasSecondary,
                textAlign = TextAlign.Center,
                style = CapType.secondary,
            )
        else if (colours) InkLine(model, kind) { if (shown.kinds.size > 1) inks = false }
        else
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 10.dp),
                Arrangement.SpaceBetween,
                Alignment.CenterVertically,
            ) {
                WordChoices(
                    shown.kinds.map { it to stringResource(it.label) },
                    if (kind in shown.kinds) kind else model.taste.kind(shown),
                    { model.choose(it) },
                    Modifier.weight(1f, fill = false),
                    tag = "screenshot-kind",
                )
                if (kind.type.coloured)
                    InkDot(
                        model.colour,
                        stringResource(R.string.screenshot_colour_and_size),
                        chosen = false,
                        onClick = { inks = true },
                        modifier = Modifier.testTag("screenshot-ink"),
                    )
                else if (kind.type.size != null)
                    model.size?.let { place ->
                        SizeWedge(
                            place,
                            model::resize,
                            model::finishResizing,
                            Modifier.padding(start = 4.dp).width(76.dp),
                        )
                    }
            }
    }
}

@Composable
private fun InkLine(model: ScreenshotEditorModel, kind: MarkKind, onPicked: () -> Unit) {
    val haptics = rememberCapHaptics()
    val names = COLOUR_NAMES.map { stringResource(it) }
    BoxWithConstraints(Modifier.fillMaxWidth().padding(horizontal = 10.dp)) {
        // The size gives way first, so every colour is whole on a narrow phone.
        val spare = maxWidth - DOT * Screenshots.COLORS.size - 12.dp
        Row(Modifier.fillMaxWidth(), Arrangement.Center, Alignment.CenterVertically) {
            Row(Modifier.weight(1f, fill = false).sideways()) {
                Screenshots.COLORS.forEachIndexed { index, colour ->
                    InkDot(
                        colour,
                        names[index],
                        chosen = model.colour == colour,
                        onClick = {
                            haptics.tick()
                            model.pick(colour)
                            if (kind.type.size == null) onPicked()
                        },
                        modifier = Modifier.testTag("screenshot-colour-$index"),
                    )
                }
            }
            model.size?.let { place ->
                SizeWedge(
                    place,
                    model::resize,
                    model::finishResizing,
                    Modifier.padding(start = 8.dp).width(spare.coerceIn(64.dp, 104.dp)),
                )
            }
        }
    }
}

private val COLOUR_NAMES =
    listOf(
        R.string.screenshot_colour_blue,
        R.string.screenshot_colour_red,
        R.string.screenshot_colour_orange,
        R.string.screenshot_colour_yellow,
        R.string.screenshot_colour_green,
        R.string.screenshot_colour_white,
        R.string.screenshot_colour_black,
    )

@Composable
fun InkDot(
    colour: Rgb,
    label: String,
    chosen: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val ring by
        animateFloatAsState(if (chosen) 1f else 0f, CapMotion.snappy(), label = "chosen colour")
    Canvas(
        modifier
            .size(width = DOT, height = 48.dp)
            .selectable(
                chosen,
                remember { MutableInteractionSource() },
                null,
                role = Role.RadioButton,
                onClick = onClick,
            )
            .semantics { contentDescription = label }
    ) {
        val radius = 11.dp.toPx() - 2.5f.dp.toPx() * ring + 0.5f.dp.toPx() * ring
        drawCircle(Color(colour.argb), radius)
        drawCircle(
            Color.White.copy(alpha = 0.28f),
            radius,
            style = Stroke(1.dp.toPx()),
        )
        if (ring > 0f)
            drawCircle(
                Color.White.copy(alpha = ring),
                13.dp.toPx(),
                style = Stroke(2.dp.toPx()),
            )
    }
}

/** Drag along it to go from fine to bold. */
@Composable
fun SizeWedge(
    place: Double,
    onChange: (Double) -> Unit,
    onFinished: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val label = stringResource(R.string.screenshot_text_size)
    val fill = CapTheme.colors.link
    val track = CapTheme.colors.selectedTray
    Slide(place, onChange, onFinished, label, modifier.testTag("screenshot-size")) { at, thumb ->
        val middle = size.height / 2
        val start = thumb
        val end = size.width - thumb
        fun wedge(to: Float): Path {
            val part = ((to - start) / (end - start)).coerceIn(0f, 1f)
            val thin = 1.5.dp.toPx()
            val thick = thin + (7.dp.toPx() - thin) * part
            return Path().apply {
                moveTo(start, middle - thin)
                lineTo(to, middle - thick)
                lineTo(to, middle + thick)
                lineTo(start, middle + thin)
                close()
            }
        }
        drawPath(wedge(end), track)
        drawPath(wedge(at), fill)
    }
}

/** An even track for settings that aren't a size. */
@Composable
fun LevelTrack(
    place: Double,
    onChange: (Double) -> Unit,
    onFinished: () -> Unit,
    label: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val fill = CapTheme.colors.link
    val track = CapTheme.colors.selectedTray
    Slide(place, onChange, onFinished, label, modifier, enabled) { at, thumb ->
        val thick = 6.dp.toPx()
        val top = size.height / 2 - thick / 2
        val round = CornerRadius(thick / 2)
        drawRoundRect(track, Offset(thumb, top), Size(size.width - 2 * thumb, thick), round)
        drawRoundRect(fill, Offset(thumb, top), Size(at - thumb, thick), round)
    }
}

@Composable
private fun Slide(
    place: Double,
    onChange: (Double) -> Unit,
    onFinished: () -> Unit,
    label: String,
    modifier: Modifier,
    enabled: Boolean = true,
    drawTrack: DrawScope.(at: Float, thumb: Float) -> Unit,
) {
    val haptics = rememberCapHaptics()
    val change by rememberUpdatedState(onChange)
    val finish by rememberUpdatedState(onFinished)
    var held by remember { mutableStateOf(false) }
    val grown by animateFloatAsState(if (held) 1f else 0f, CapMotion.bouncy(), label = "thumb")
    Canvas(
        modifier
            .height(48.dp)
            .semantics {
                contentDescription = label
                progressBarRangeInfo = ProgressBarRangeInfo(place.toFloat(), 0f..1f)
                if (!enabled) {
                    disabled()
                    return@semantics
                }
                setProgress {
                    change(it.toDouble().coerceIn(0.0, 1.0))
                    finish()
                    true
                }
            }
            .graphicsLayer { alpha = if (enabled) 1f else OUT_OF_USE }
            .pointerInput(enabled) {
                if (!enabled) return@pointerInput
                val thumb = THUMB.toPx()
                fun at(x: Float) = ((x - thumb) / (size.width - 2 * thumb)).coerceIn(0f, 1f)
                awaitEachGesture {
                    val down = awaitFirstDown()
                    held = true
                    var last = at(down.position.x)
                    change(last.toDouble())
                    down.consume()
                    drag(down.id) {
                        val next = at(it.position.x)
                        if (next != last && (next == 0f || next == 1f)) haptics.detent()
                        last = next
                        change(next.toDouble())
                        it.consume()
                    }
                    held = false
                    finish()
                }
            }
    ) {
        val thumb = THUMB.toPx()
        val at = thumb + (size.width - 2 * thumb) * place.toFloat()
        drawTrack(at, thumb)
        drawCircle(
            Color.Black.copy(alpha = 0.2f),
            thumb * (1f + 0.18f * grown),
            Offset(at, size.height / 2 + 1.dp.toPx()),
        )
        drawCircle(
            Color.White,
            thumb * (0.94f + 0.18f * grown),
            Offset(at, size.height / 2),
        )
    }
}

@Composable
fun <T> WordChoices(
    options: List<Pair<T, String>>,
    selected: T?,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
    tag: String? = null,
) {
    val haptics = rememberCapHaptics()
    val row = rememberScrollState()
    Row(modifier.sideways(row).selectableGroup()) {
        options.forEachIndexed { index, (option, label) ->
            val chosen = option == selected
            Word(
                label,
                chosen,
                Modifier.inView(chosen, row)
                    .selectable(
                        chosen,
                        remember { MutableInteractionSource() },
                        null,
                        role = Role.RadioButton,
                    ) {
                        if (!chosen) haptics.tick()
                        onSelect(option)
                    }
                    .then(if (tag == null) Modifier else Modifier.testTag("$tag-$index")),
            )
        }
    }
}

@Composable
private fun Word(label: String, chosen: Boolean, modifier: Modifier) {
    val ink by
        animateColorAsState(
            if (chosen) Color.White else CapTheme.colors.onCanvasSecondary.copy(alpha = UNCHOSEN),
            CapMotion.fade(),
            label = "word",
        )
    val bar by animateFloatAsState(if (chosen) 1f else 0f, CapMotion.snappy(), label = "word bar")
    Box(modifier.heightIn(min = 48.dp), Alignment.Center) {
        Text(
            label,
            Modifier.padding(horizontal = 9.dp).drawBehind {
                val line = Size(size.width * bar, 2.dp.toPx())
                drawRoundRect(
                    Color.White,
                    Offset((size.width - line.width) / 2, size.height + 4.dp.toPx()),
                    line,
                    CornerRadius(line.height / 2),
                    alpha = bar,
                )
            },
            color = ink,
            style = CapType.secondary,
            maxLines = 1,
            softWrap = false,
        )
    }
}

/** A word that is on while it is underlined. */
@Composable
fun WordSwitch(
    label: String,
    on: Boolean,
    onChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = rememberCapHaptics()
    Word(
        label,
        on,
        modifier.toggleable(
            on,
            remember { MutableInteractionSource() },
            null,
            role = Role.Switch,
        ) {
            haptics.tick()
            onChange(it)
        },
    )
}

@Composable
fun DockAction(text: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier.heightIn(min = 48.dp).clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text,
            Modifier.background(CapTheme.colors.tray, CircleShape)
                .padding(horizontal = 14.dp, vertical = 8.dp),
            color = CapTheme.colors.link,
            style = CapType.secondary,
            maxLines = 1,
            softWrap = false,
        )
    }
}

private val THUMB: Dp = 10.dp
private val DOT: Dp = 36.dp
const val UNCHOSEN = 0.74f
private const val OUT_OF_USE = 0.38f
