package so.cap.mobile.features.studio

import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.roundToInt
import so.cap.kit.CameraConfiguration
import so.cap.kit.CameraShape
import so.cap.kit.Studio
import so.cap.kit.StudioTouch
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

/** One thing that can be done to what is selected. */
class StudioAction(
    val label: String,
    @DrawableRes val icon: Int,
    val tag: String,
    val enabled: Boolean = true,
    val selected: Boolean = false,
    val onClick: () -> Unit,
)

private val ActionWidth = 64.dp
private val ControlWidth = 148.dp

@Composable
internal fun StudioToolRow(
    model: StudioEditorModel,
    offersHide: Boolean,
    modifier: Modifier = Modifier,
) {
    val zooms = model.project.zoomSegments.size
    val tools =
        StudioEditorModel.Tool.entries.filter {
            when (it) {
                StudioEditorModel.Tool.CAMERA -> model.project.recording.camera != null
                StudioEditorModel.Tool.HIDE -> offersHide
                else -> true
            }
        }
    BoxWithConstraints(modifier.testTag("studio-tool-row")) {
        Row(
            Modifier.fillMaxHeight()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 8.dp)
                .widthIn(min = maxWidth - 16.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            tools.forEach { tool ->
                ActionButton(
                    StudioAction(
                        label = toolLabel(tool),
                        icon = toolIcon(tool),
                        tag = "studio-tool-" + tool.name.lowercase(Locale.ROOT),
                    ) {
                        model.choose(tool)
                    },
                    width = null,
                    count = zooms.takeIf { tool == StudioEditorModel.Tool.ZOOM && it > 0 },
                )
            }
        }
    }
}

@Composable
internal fun ActionButton(
    action: StudioAction,
    modifier: Modifier = Modifier,
    width: Dp? = ActionWidth,
    count: Int? = null,
) {
    val tint = if (action.selected) CapTheme.colors.link else Color.White
    Column(
        modifier
            .then(if (width != null) Modifier.width(width) else Modifier.widthIn(min = ActionWidth))
            .fillMaxHeight()
            .testTag(action.tag)
            .clip(RoundedCornerShape(12.dp))
            .semantics { if (action.selected) selected = true }
            .clickable(enabled = action.enabled, role = Role.Button, onClick = action.onClick)
            .graphicsLayer { alpha = if (action.enabled) 1f else 0.35f }
            .padding(horizontal = if (width != null) 2.dp else 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterVertically),
    ) {
        Icon(painterResource(action.icon), null, Modifier.size(22.dp), tint = tint)
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(action.label, style = CapType.caption, color = tint, maxLines = 1)
            if (count != null) {
                Text(
                    count.toString(),
                    style = CapType.caption.monospacedDigit(),
                    color = CapTheme.colors.link,
                    maxLines = 1,
                )
            }
        }
    }
}

/** The bottom row while something is selected: the way back, its one control, then its verbs. */
@Composable
internal fun StudioSelectionRow(
    model: StudioEditorModel,
    selection: TimelineSelection,
    modifier: Modifier = Modifier,
) {
    var pickingSpeed by remember(selection) { mutableStateOf(false) }
    if (pickingSpeed && selection is TimelineSelection.Clip) {
        SpeedRow(model, { pickingSpeed = false }, modifier)
        return
    }
    val actions = selectionActions(model, selection) { pickingSpeed = true }
    BoxWithConstraints(modifier.testTag("studio-selection-row")) {
        val scale = LocalDensity.current.fontScale.coerceIn(1f, 1.4f)
        val button = ActionWidth * scale
        val room = maxWidth - 48.dp - button * actions.size - 8.dp
        val fits = room >= ControlWidth
        Row(
            Modifier.fillMaxSize()
                .then(if (fits) Modifier else Modifier.horizontalScroll(rememberScrollState()))
                .padding(end = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BackButton { model.select(TimelineSelection.Nothing) }
            Box(
                Modifier.width(if (fits) room else ControlWidth).padding(end = 12.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                SelectionControl(model, selection)
            }
            actions.forEach { ActionButton(it, width = button) }
        }
    }
}

/** Every speed at once, so one tap sets it and the clip on the timeline answers. */
@Composable
private fun SpeedRow(model: StudioEditorModel, onBack: () -> Unit, modifier: Modifier) {
    val haptics = rememberCapHaptics()
    val quiet = model.quietParts
    val saved =
        remember(quiet, model.timeline) { model.project.quietSecondsSaved(quiet) }.roundToInt()
    BackHandler(onBack = onBack)
    Row(
        modifier.testTag("studio-speed-row").selectableGroup(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BackButton(onBack)
        LazyRow(
            Modifier.weight(1f).fillMaxHeight(),
            rememberLazyListState((Studio.SPEEDS.indexOf(model.clipSpeed) - 2).coerceAtLeast(0)),
            contentPadding = PaddingValues(end = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (saved > 0)
                item {
                    QuietParts(saved) {
                        haptics.detent()
                        model.speedUpQuietParts(quiet)
                    }
                }
            items(Studio.SPEEDS) { speed ->
                val chosen = speed == model.clipSpeed
                Box(
                    Modifier.fillMaxHeight()
                        .widthIn(min = 56.dp)
                        .selectable(chosen, role = Role.RadioButton) {
                            haptics.detent()
                            model.changeSpeed(speed)
                        }
                        .testTag("studio-speed-$speed"),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        speedLabel(speed),
                        style = CapType.control.monospacedDigit(),
                        color =
                            if (chosen) CapTheme.colors.link else CapTheme.colors.onCanvasSecondary,
                    )
                }
            }
        }
    }
}

/** Plays every long pause fast, in all clips. It goes once there is nothing left to save. */
@Composable
private fun QuietParts(seconds: Int, onClick: () -> Unit) {
    Column(
        Modifier.fillMaxHeight()
            .testTag("studio-speed-quiet")
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 12.dp),
        verticalArrangement = Arrangement.Center,
    ) {
        Text(
            stringResource(R.string.studio_speed_quiet),
            style = CapType.control,
            color = Color.White,
            maxLines = 1,
        )
        Text(
            pluralStringResource(R.plurals.studio_speed_quiet_saves, seconds, seconds),
            style = CapType.secondary.monospacedDigit(),
            color = CapTheme.colors.onCanvasSecondary,
            maxLines = 1,
        )
    }
}

internal fun speedLabel(speed: Double): String =
    (if (speed % 1.0 == 0.0) speed.toInt().toString() else speed.toString()) + "×"

@Composable
internal fun BackButton(onClick: () -> Unit) {
    val label = stringResource(R.string.studio_back_to_tools)
    Box(
        Modifier.size(48.dp)
            .testTag("studio-back")
            .clip(RoundedCornerShape(24.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(CapIcons.Back),
            null,
            Modifier.size(22.dp),
            tint = CapTheme.colors.onCanvasSecondary,
        )
    }
}

@Composable
internal fun selectionActions(
    model: StudioEditorModel,
    selection: TimelineSelection,
    onSpeed: () -> Unit,
): List<StudioAction> =
    when (selection) {
        is TimelineSelection.Clip ->
            listOf(
                StudioAction(
                    stringResource(R.string.studio_split),
                    CapIcons.Split,
                    "studio-split",
                    enabled =
                        model.canSplit &&
                            model.timeline.locate(model.outputTime)?.index == selection.index,
                    onClick = model::split,
                ),
                StudioAction(
                    stringResource(R.string.studio_speed),
                    CapIcons.Speed,
                    "studio-speed",
                    selected = model.clipSpeed != 1.0,
                    onClick = onSpeed,
                ),
                StudioAction(
                    stringResource(R.string.studio_delete),
                    CapIcons.Delete,
                    "studio-delete-clip",
                    enabled = model.canDelete,
                    onClick = model::deleteSelected,
                ),
            )
        is TimelineSelection.Zoom ->
            listOf(
                StudioAction(
                    stringResource(
                        if (model.isPlaying) R.string.player_pause else R.string.player_play
                    ),
                    if (model.isPlaying) CapIcons.Pause else CapIcons.Play,
                    "studio-zoom-play",
                    onClick = model::togglePlay,
                ),
                StudioAction(
                    stringResource(R.string.studio_delete),
                    CapIcons.Delete,
                    "studio-zoom-delete",
                    onClick = model::deleteZoom,
                ),
            )
        TimelineSelection.Camera -> cameraActions(model)
        else -> emptyList()
    }

@Composable
private fun cameraActions(model: StudioEditorModel): List<StudioAction> {
    val camera = model.shown.camera
    fun change(next: CameraConfiguration) = model.changeShown(model.shown.copy(camera = next))
    if (camera.hide) {
        return listOf(
            StudioAction(
                stringResource(R.string.camera_show),
                CapIcons.Camera,
                "studio-camera-show",
                onClick = { change(camera.copy(hide = false)) },
            )
        )
    }
    val shape = camera.look()
    return listOf(
        StudioAction(
            stringResource(shape.label),
            shape.icon,
            "studio-camera-shape",
            onClick = { change(camera.with(shape.next())) },
        ),
        StudioAction(
            stringResource(R.string.camera_mirror),
            CapIcons.FlipCamera,
            "studio-camera-mirror",
            selected = camera.mirror,
            onClick = { change(camera.copy(mirror = !camera.mirror)) },
        ),
        StudioAction(
            stringResource(R.string.camera_hide),
            CapIcons.CameraOff,
            "studio-camera-hide",
            onClick = { change(camera.copy(hide = true)) },
        ),
    )
}

private enum class CameraLook(val label: Int, @DrawableRes val icon: Int) {
    Circle(R.string.camera_shape_circle, CapIcons.Circle),
    Square(R.string.camera_shape_square, CapIcons.Square),
    Source(R.string.camera_shape_source, R.drawable.ic_studio_upright);

    fun next() = entries[(ordinal + 1) % entries.size]
}

private fun CameraConfiguration.look(): CameraLook =
    when {
        shape == CameraShape.SOURCE -> CameraLook.Source
        rounding >= Studio.ROUND_CAMERA -> CameraLook.Circle
        else -> CameraLook.Square
    }

private fun CameraConfiguration.with(look: CameraLook): CameraConfiguration =
    when (look) {
        CameraLook.Circle -> copy(shape = CameraShape.SQUARE, rounding = Studio.ROUND_CAMERA)
        CameraLook.Square -> copy(shape = CameraShape.SQUARE, rounding = Studio.SQUARE_CAMERA)
        CameraLook.Source -> copy(shape = CameraShape.SOURCE, rounding = Studio.SQUARE_CAMERA)
    }

@Composable
private fun SelectionControl(model: StudioEditorModel, selection: TimelineSelection) {
    when (selection) {
        is TimelineSelection.Clip -> {
            val timeline = model.displayedTimeline
            val start = timeline.outputStarts.getOrNull(selection.index) ?: return
            val end =
                timeline.outputStarts.getOrNull(selection.index + 1) ?: timeline.outputDuration
            Column(Modifier.testTag("studio-clip")) {
                Text(
                    stringResource(R.string.studio_clip_number, selection.index + 1),
                    style = CapType.control,
                    color = Color.White,
                    maxLines = 1,
                )
                val speed = timeline.clips[selection.index].speed
                val length = stringResource(R.string.studio_seconds, end - start)
                Text(
                    if (speed == 1.0) length else "$length, ${speedLabel(speed)}",
                    style = CapType.secondary.monospacedDigit(),
                    color = CapTheme.colors.onCanvasSecondary,
                    maxLines = 1,
                )
            }
        }
        is TimelineSelection.Zoom -> {
            val zoom = model.project.zoomSegments.getOrNull(selection.index) ?: return
            RowSlider(
                label = stringResource(R.string.zoom_amount),
                value = zoom.amount,
                range = Studio.MIN_ZOOM_AMOUNT.toFloat()..MAX_STRENGTH,
                format = { String.format(Locale.ROOT, "%.1f×", it) },
                step = 0.1,
                onAdjust = model::adjustZoomAmount,
                onFinished = model::finishAdjusting,
                modifier = Modifier.testTag("studio-zoom-amount"),
            )
        }
        TimelineSelection.Camera -> {
            val shown = model.shown
            if (shown.camera.hide) {
                Text(
                    stringResource(R.string.camera_hidden),
                    style = CapType.secondary,
                    color = CapTheme.colors.onCanvasSecondary,
                )
                return
            }
            RowSlider(
                label = stringResource(R.string.camera_size),
                value = shown.camera.size,
                range = StudioTouch.MIN_CAMERA.toFloat()..StudioTouch.MAX_CAMERA.toFloat(),
                format = { "${it.roundToInt()}%" },
                onAdjust = {
                    model.adjustShown(shown.copy(camera = shown.camera.copy(size = it)))
                },
                onFinished = model::finishAdjusting,
                modifier = Modifier.testTag("studio-camera-size"),
            )
        }
        else -> Unit
    }
}

private const val MAX_STRENGTH = 4f

@Composable
private fun RowSlider(
    label: String,
    value: Double,
    range: ClosedFloatingPointRange<Float>,
    format: (Double) -> String,
    onAdjust: (Double) -> Unit,
    onFinished: () -> Unit,
    modifier: Modifier = Modifier,
    step: Double = 1.0,
) {
    Column(verticalArrangement = Arrangement.Center) {
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(label, style = CapType.caption, color = Color.White, maxLines = 1)
            Text(
                format(value),
                Modifier.widthIn(min = 36.dp),
                style = CapType.caption.monospacedDigit(),
                color = CapTheme.colors.onCanvasSecondary,
                maxLines = 1,
            )
        }
        TickTrack(label, format(value), value, range, step, onAdjust, onFinished, modifier)
    }
}

@Composable
internal fun toolLabel(tool: StudioEditorModel.Tool): String =
    stringResource(
        when (tool) {
            StudioEditorModel.Tool.BACKGROUND -> R.string.studio_tool_background
            StudioEditorModel.Tool.ZOOM -> R.string.studio_tool_zoom
            StudioEditorModel.Tool.WORDS -> R.string.studio_tool_words
            StudioEditorModel.Tool.CAPTIONS -> R.string.studio_tool_captions
            StudioEditorModel.Tool.CAMERA -> R.string.studio_tool_camera
            StudioEditorModel.Tool.HIDE -> R.string.studio_tool_hide
            StudioEditorModel.Tool.SHAPE -> R.string.studio_tool_shape
        }
    )

@DrawableRes
private fun toolIcon(tool: StudioEditorModel.Tool): Int =
    when (tool) {
        StudioEditorModel.Tool.BACKGROUND -> CapIcons.Background
        StudioEditorModel.Tool.ZOOM -> CapIcons.Zoom
        StudioEditorModel.Tool.WORDS -> CapIcons.Words
        StudioEditorModel.Tool.CAPTIONS -> CapIcons.Captions
        StudioEditorModel.Tool.CAMERA -> CapIcons.CameraBubble
        StudioEditorModel.Tool.HIDE -> CapIcons.Blur
        StudioEditorModel.Tool.SHAPE -> CapIcons.Reframe
    }
