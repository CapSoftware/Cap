package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.SliderState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.scale
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.AspectRatio
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.CameraConfiguration
import so.cap.kit.CameraPosition
import so.cap.kit.CameraShape
import so.cap.kit.CameraXPosition
import so.cap.kit.CameraYPosition
import so.cap.kit.CapFormat
import so.cap.kit.DeviceFinish
import so.cap.kit.DeviceStyle
import so.cap.kit.Studio
import so.cap.kit.TrimTrack
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.edit.EditorTimeline
import so.cap.mobile.features.edit.Filmstrip

private val PanelText = Color.White.copy(alpha = 0.6f)
private val Track = Color.White.copy(alpha = 0.16f)
private val ZoomColor = Color(0xFFA78BFA)

private enum class SourceKind(@StringRes val label: Int) {
    Wallpaper(R.string.background_wallpaper),
    Gradient(R.string.background_gradient),
    Color(R.string.background_color),
}

private fun BackgroundSource.kind(): SourceKind =
    when (this) {
        BackgroundSource.None -> SourceKind.Color
        is BackgroundSource.Wallpaper -> SourceKind.Wallpaper
        is BackgroundSource.Gradient -> SourceKind.Gradient
        is BackgroundSource.Color -> SourceKind.Color
    }

@Composable
fun BackgroundPanel(
    background: BackgroundConfiguration,
    onChange: (BackgroundConfiguration) -> Unit,
    onAdjust: (BackgroundConfiguration) -> Unit,
    onAdjusted: () -> Unit,
    modifier: Modifier = Modifier,
    aspectRatio: AspectRatio? = null,
    onAspectRatio: (AspectRatio) -> Unit = {},
    statusBarKnown: Boolean = false,
) {
    var kind by rememberSaveable { mutableStateOf(background.source.kind()) }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(14.dp)) {
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth().padding(horizontal = 16.dp)) {
            SourceKind.entries.forEachIndexed { index, option ->
                SegmentedButton(
                    selected = kind == option,
                    onClick = { kind = option },
                    shape = SegmentedButtonDefaults.itemShape(index, SourceKind.entries.size),
                    icon = {},
                    colors = segmentColors(),
                ) {
                    Text(stringResource(option.label), maxLines = 1)
                }
            }
        }
        val sources: List<BackgroundSource> =
            when (kind) {
                SourceKind.Wallpaper -> Studio.WALLPAPER_PRESETS
                SourceKind.Gradient -> Studio.GRADIENT_PRESETS
                SourceKind.Color -> Studio.COLORS.map { BackgroundSource.Color(it) }
            }
        Row(
            Modifier.fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            sources.forEachIndexed { index, source ->
                val wallpaper =
                    (source as? BackgroundSource.Wallpaper)?.let { DesignWallpaper.of(it.id) }
                Swatch(
                    source = source,
                    selected = source == background.source,
                    label =
                        wallpaper?.let { stringResource(it.label) }
                            ?: stringResource(R.string.background_swatch, index + 1, sources.size),
                ) {
                    onChange(background.copy(source = source))
                }
            }
        }
        DeviceSection(background.device, statusBarKnown) { onChange(background.copy(device = it)) }
        Column(
            Modifier.padding(horizontal = 16.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            LabeledSlider(R.string.background_padding, background.padding, 0f..40f, onAdjusted) {
                onAdjust(background.copy(padding = it))
            }
            LabeledSlider(R.string.background_rounding, background.rounding, 0f..100f, onAdjusted) {
                onAdjust(background.copy(rounding = it))
            }
            LabeledSlider(R.string.background_shadow, background.shadow, 0f..100f, onAdjusted) {
                onAdjust(background.copy(shadow = it))
            }
        }
        if (aspectRatio != null) {
            Text(
                stringResource(R.string.background_aspect),
                Modifier.padding(horizontal = 16.dp),
                style = MaterialTheme.typography.labelMedium,
                color = PanelText,
            )
            Row(
                Modifier.fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                AspectRatio.entries.forEach { option ->
                    FilterChip(
                        selected = option == aspectRatio,
                        onClick = { onAspectRatio(option) },
                        label = { Text(stringResource(option.label)) },
                        colors =
                            FilterChipDefaults.filterChipColors(
                                containerColor = Track,
                                labelColor = Color.White,
                                selectedContainerColor = Color.White,
                                selectedLabelColor = Color.Black,
                            ),
                        border = null,
                    )
                }
            }
        }
        Spacer(Modifier.height(4.dp))
    }
}

private val DesignWallpaper.label: Int
    get() =
        when (this) {
            DesignWallpaper.Sky -> R.string.background_sky
            DesignWallpaper.Dusk -> R.string.background_dusk
            DesignWallpaper.Paper -> R.string.background_paper
            DesignWallpaper.Ink -> R.string.background_ink
            DesignWallpaper.Mint -> R.string.background_mint
            DesignWallpaper.Sand -> R.string.background_sand
        }

private val AspectRatio.label: Int
    get() =
        when (this) {
            AspectRatio.AUTO -> R.string.aspect_auto
            AspectRatio.WIDE -> R.string.aspect_wide
            AspectRatio.VERTICAL -> R.string.aspect_vertical
            AspectRatio.SQUARE -> R.string.aspect_square
            AspectRatio.CLASSIC -> R.string.aspect_classic
            AspectRatio.TALL -> R.string.aspect_tall
        }

@Composable
private fun Swatch(
    source: BackgroundSource,
    selected: Boolean,
    label: String,
    onClick: () -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val scale by animateFloatAsState(if (selected) 1f else 0.92f, label = "swatch")
    val ring by
        animateColorAsState(if (selected) Color.White else Color.Transparent, label = "ring")
    Box(
        Modifier.size(58.dp)
            .scale(scale)
            .border(BorderStroke(2.5.dp, ring), RoundedCornerShape(16.dp))
            .padding(4.dp)
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.RadioButton) {
                haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                onClick()
            }
            .semantics {
                contentDescription = label
                this.selected = selected
            }
    ) {
        when (source) {
            BackgroundSource.None -> Unit
            is BackgroundSource.Wallpaper -> {
                val design = DesignWallpaper.of(source.id)
                if (design != null) {
                    Canvas(Modifier.fillMaxSize()) { drawDesignWallpaperSwatch(design) }
                } else {
                    Wallpaper.of(source.id)?.let {
                        Image(
                            painterResource(it.thumbnail),
                            contentDescription = null,
                            contentScale = ContentScale.Crop,
                            modifier = Modifier.fillMaxSize(),
                        )
                    }
                }
            }
            is BackgroundSource.Gradient ->
                Canvas(Modifier.fillMaxSize()) { drawRect(gradientBrush(source, size)) }
            is BackgroundSource.Color ->
                Box(Modifier.fillMaxSize().background(Color(source.value.argb)))
        }
    }
}

@Composable
fun LabeledSlider(
    @StringRes label: Int,
    value: Double,
    range: ClosedFloatingPointRange<Float>,
    onFinished: () -> Unit,
    format: (Double) -> String = { it.toInt().toString() },
    onChange: (Double) -> Unit,
) {
    val name = stringResource(label)
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
            name,
            Modifier.width(88.dp),
            style = MaterialTheme.typography.labelLarge,
            color = Color.White,
        )
        val state = remember(range) { SliderState(value.toFloat().coerceIn(range), 0, range) }
        SideEffect { if (!state.isDragging) state.value = value.toFloat().coerceIn(range) }
        Slider(
            state = state,
            onValueChange = {
                state.value = it
                onChange(it.toDouble())
            },
            onValueChangeFinished = onFinished,
            modifier = Modifier.weight(1f).semantics { contentDescription = name },
            colors =
                SliderDefaults.colors(
                    thumbColor = Color.White,
                    activeTrackColor = Color.White,
                    inactiveTrackColor = Track,
                ),
        )
        Text(
            format(value),
            Modifier.width(44.dp).padding(start = 8.dp),
            style = MaterialTheme.typography.labelLarge,
            color = PanelText,
        )
    }
}

@Composable
private fun segmentColors() =
    SegmentedButtonDefaults.colors(
        activeContainerColor = Color.White,
        activeContentColor = Color.Black,
        activeBorderColor = Color.White,
        inactiveContainerColor = Color.Transparent,
        inactiveContentColor = Color.White,
        inactiveBorderColor = Track,
    )

private enum class ShapeOption(@StringRes val label: Int) {
    Circle(R.string.camera_shape_circle),
    Square(R.string.camera_shape_square),
    Source(R.string.camera_shape_source),
}

private fun CameraConfiguration.shapeOption(): ShapeOption =
    when {
        shape == CameraShape.SOURCE -> ShapeOption.Source
        rounding >= Studio.ROUND_CAMERA -> ShapeOption.Circle
        else -> ShapeOption.Square
    }

private fun CameraConfiguration.with(option: ShapeOption): CameraConfiguration =
    when (option) {
        ShapeOption.Circle -> copy(shape = CameraShape.SQUARE, rounding = Studio.ROUND_CAMERA)
        ShapeOption.Square -> copy(shape = CameraShape.SQUARE, rounding = Studio.SQUARE_CAMERA)
        ShapeOption.Source -> copy(shape = CameraShape.SOURCE, rounding = Studio.SQUARE_CAMERA)
    }

@Composable
fun CameraPanel(
    camera: CameraConfiguration,
    hasCamera: Boolean,
    onChange: (CameraConfiguration) -> Unit,
    onAdjust: (CameraConfiguration) -> Unit,
    onAdjusted: () -> Unit,
    modifier: Modifier = Modifier,
) {
    if (!hasCamera) {
        Box(modifier.fillMaxWidth().padding(32.dp), contentAlignment = Alignment.Center) {
            Text(stringResource(R.string.camera_none), color = PanelText)
        }
        return
    }
    Column(
        modifier.padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            PositionGrid(camera.position) { onChange(camera.copy(position = it)) }
            Text(
                stringResource(R.string.camera_drag_hint),
                Modifier.weight(1f),
                style = MaterialTheme.typography.bodySmall,
                color = PanelText,
            )
        }
        LabeledSlider(R.string.camera_size, camera.size, 10f..50f, onAdjusted) {
            onAdjust(camera.copy(size = it))
        }
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
            val current = camera.shapeOption()
            ShapeOption.entries.forEachIndexed { index, option ->
                SegmentedButton(
                    selected = current == option,
                    onClick = { onChange(camera.with(option)) },
                    shape = SegmentedButtonDefaults.itemShape(index, ShapeOption.entries.size),
                    icon = {},
                    colors = segmentColors(),
                ) {
                    Text(stringResource(option.label), maxLines = 1)
                }
            }
        }
        SwitchRow(R.string.camera_mirror, camera.mirror) { onChange(camera.copy(mirror = it)) }
        SwitchRow(R.string.camera_hide, camera.hide) { onChange(camera.copy(hide = it)) }
    }
}

@Composable
private fun DeviceSection(
    device: DeviceStyle,
    statusBarKnown: Boolean,
    onChange: (DeviceStyle) -> Unit,
) {
    Column(
        Modifier.padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            stringResource(R.string.device_section),
            style = MaterialTheme.typography.labelMedium,
            color = PanelText,
        )
        SwitchRow(R.string.device_frame, device.frame) { onChange(device.copy(frame = it)) }
        if (device.frame) {
            SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                DeviceFinish.entries.forEachIndexed { index, finish ->
                    SegmentedButton(
                        selected = device.finish == finish,
                        onClick = { onChange(device.copy(finish = finish)) },
                        shape = SegmentedButtonDefaults.itemShape(index, DeviceFinish.entries.size),
                        icon = {},
                        colors = segmentColors(),
                    ) {
                        Text(stringResource(finish.label), maxLines = 1)
                    }
                }
            }
            SwitchRow(R.string.device_punch_hole, device.punchHole) {
                onChange(device.copy(punchHole = it))
            }
        }
        SwitchRow(
            R.string.device_status_bar,
            device.cleanStatusBar && statusBarKnown,
            enabled = statusBarKnown,
        ) {
            onChange(device.copy(cleanStatusBar = it))
        }
        if (!statusBarKnown) {
            Text(
                stringResource(R.string.device_status_bar_unknown),
                style = MaterialTheme.typography.bodySmall,
                color = PanelText,
            )
        }
    }
}

private val DeviceFinish.label: Int
    get() =
        when (this) {
            DeviceFinish.LIGHT -> R.string.device_finish_light
            DeviceFinish.DARK -> R.string.device_finish_dark
        }

@Composable
internal fun SwitchRow(
    @StringRes label: Int,
    checked: Boolean,
    enabled: Boolean = true,
    onChange: (Boolean) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(CapTheme.controlRadius))
            .clickable(enabled = enabled, role = Role.Switch) { onChange(!checked) }
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stringResource(label),
            Modifier.weight(1f),
            style = MaterialTheme.typography.bodyLarge,
            color = if (enabled) Color.White else PanelText,
        )
        Switch(checked = checked, onCheckedChange = null, enabled = enabled)
    }
}

private val anchors =
    listOf(
        CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP) to
            R.string.camera_anchor_top_left,
        CameraPosition(CameraXPosition.CENTER, CameraYPosition.TOP) to
            R.string.camera_anchor_top_center,
        CameraPosition(CameraXPosition.RIGHT, CameraYPosition.TOP) to
            R.string.camera_anchor_top_right,
        CameraPosition(CameraXPosition.LEFT, CameraYPosition.BOTTOM) to
            R.string.camera_anchor_bottom_left,
        CameraPosition(CameraXPosition.CENTER, CameraYPosition.BOTTOM) to
            R.string.camera_anchor_bottom_center,
        CameraPosition(CameraXPosition.RIGHT, CameraYPosition.BOTTOM) to
            R.string.camera_anchor_bottom_right,
    )

@Composable
private fun PositionGrid(position: CameraPosition, onChoose: (CameraPosition) -> Unit) {
    val haptics = LocalHapticFeedback.current
    val accent = CapTheme.colors.blue
    Box(
        Modifier.size(width = 150.dp, height = 92.dp)
            .clip(RoundedCornerShape(14.dp))
            .background(Color.White.copy(alpha = 0.08f))
            .border(1.dp, Track, RoundedCornerShape(14.dp))
            .padding(10.dp)
    ) {
        Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.SpaceBetween) {
            anchors.chunked(3).forEach { row ->
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    row.forEach { (anchor, label) ->
                        val chosen = anchor == position
                        val size by animateDpAsState(if (chosen) 22.dp else 14.dp, label = "anchor")
                        val name = stringResource(label)
                        Box(Modifier.size(28.dp), contentAlignment = Alignment.Center) {
                            Box(
                                Modifier.size(size)
                                    .clip(CircleShape)
                                    .background(
                                        if (chosen) accent else Color.White.copy(alpha = 0.35f)
                                    )
                                    .clickable(role = Role.RadioButton) {
                                        haptics.performHapticFeedback(
                                            HapticFeedbackType.SegmentTick
                                        )
                                        onChoose(anchor)
                                    }
                                    .semantics {
                                        contentDescription = name
                                        selected = chosen
                                    }
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
fun ClipsPanel(
    model: StudioEditorModel,
    filmstrip: Filmstrip?,
    aspect: Float,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier.padding(horizontal = 12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        TimeReadout(model)
        EditorTimeline(model, filmstrip, aspect)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            PanelAction(
                R.drawable.ic_content_cut,
                R.string.studio_split,
                model.canSplit,
                model::split,
            )
            PanelAction(
                R.drawable.ic_delete,
                R.string.studio_delete_clip,
                model.canDelete,
                model::deleteSelected,
            )
        }
    }
}

@Composable
private fun TimeReadout(model: StudioEditorModel) {
    Text(
        stringResource(
            R.string.studio_time,
            CapFormat.timestamp(model.outputTime),
            CapFormat.timestamp(model.timeline.outputDuration),
        ),
        Modifier.fillMaxWidth(),
        style = MaterialTheme.typography.labelLarge,
        color = PanelText,
    )
}

@Composable
private fun PanelAction(icon: Int, @StringRes label: Int, enabled: Boolean, onClick: () -> Unit) {
    TextButton(onClick = onClick, enabled = enabled) {
        Icon(painterResource(icon), contentDescription = null, modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(6.dp))
        Text(stringResource(label))
    }
}

@Composable
fun ZoomPanel(
    model: StudioEditorModel,
    filmstrip: Filmstrip?,
    aspect: Float,
    onSuggest: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val project = model.project
    val selected = model.selectedZoom?.let { project.zoomSegments.getOrNull(it) }
    Column(
        modifier.padding(horizontal = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        TimeReadout(model)
        EditorTimeline(model, filmstrip, aspect)
        ZoomLane(model)
        if (selected == null) {
            ZoomActions(model, onSuggest)
            return@Column
        }
        LabeledSlider(
            R.string.zoom_amount,
            selected.amount,
            Studio.MIN_ZOOM_AMOUNT.toFloat()..Studio.MAX_ZOOM_AMOUNT.toFloat(),
            model::finishAdjusting,
            format = { String.format(Locale.ROOT, "%.1f×", it) },
        ) {
            val index = model.selectedZoom ?: return@LabeledSlider
            model.adjust(project.replacingZoom(index, selected.copy(amount = it)))
        }
        if (selected.suggested) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    painterResource(R.drawable.ic_auto_awesome),
                    contentDescription = null,
                    modifier = Modifier.padding(start = 4.dp).size(16.dp),
                    tint = ZoomColor,
                )
                Text(
                    stringResource(R.string.zoom_suggested_hint),
                    Modifier.weight(1f).padding(start = 8.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = PanelText,
                )
                PanelAction(R.drawable.ic_delete, R.string.zoom_discard, true, model::deleteZoom)
                FilledTonalButton(
                    onClick = model::keepZoom,
                    colors =
                        ButtonDefaults.filledTonalButtonColors(
                            containerColor = ZoomColor,
                            contentColor = Color.Black,
                        ),
                ) {
                    Icon(
                        painterResource(R.drawable.ic_check),
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(6.dp))
                    Text(stringResource(R.string.zoom_keep), fontWeight = FontWeight.SemiBold)
                }
            }
            return@Column
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(R.string.zoom_focus_hint),
                Modifier.weight(1f).padding(start = 4.dp),
                style = MaterialTheme.typography.bodySmall,
                color = PanelText,
            )
            PanelAction(R.drawable.ic_delete, R.string.zoom_delete, true, model::deleteZoom)
        }
    }
}

@Composable
private fun ZoomActions(model: StudioEditorModel, onSuggest: () -> Unit) {
    val analysis = model.analysis
    if (analysis is StudioEditorModel.ZoomAnalysis.Running) {
        Column(
            Modifier.testTag("zoom-analysis"),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    painterResource(R.drawable.ic_auto_awesome),
                    contentDescription = null,
                    modifier = Modifier.padding(start = 4.dp).size(16.dp),
                    tint = ZoomColor,
                )
                Text(
                    stringResource(R.string.zoom_analysing, (analysis.progress * 100).toInt()),
                    Modifier.weight(1f).padding(start = 8.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = Color.White,
                )
                TextButton(onClick = model::stopSuggesting) {
                    Text(stringResource(R.string.zoom_stop))
                }
            }
            LinearProgressIndicator(
                progress = { analysis.progress },
                modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp).height(4.dp),
                color = ZoomColor,
                trackColor = Color.White.copy(alpha = 0.12f),
            )
        }
        return
    }
    val waiting = model.project.zoomSegments.count { it.suggested }
    Text(
        when {
            waiting > 0 ->
                pluralStringResource(R.plurals.zoom_suggestions_waiting, waiting, waiting)
            analysis is StudioEditorModel.ZoomAnalysis.Failed ->
                stringResource(R.string.zoom_analysis_failed)
            analysis is StudioEditorModel.ZoomAnalysis.Finished && analysis.found == 0 ->
                stringResource(R.string.zoom_none_found)
            else -> stringResource(R.string.zoom_empty_hint)
        },
        Modifier.fillMaxWidth().padding(start = 4.dp).testTag("zoom-hint"),
        style = MaterialTheme.typography.bodySmall,
        color = PanelText,
    )
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
        PanelAction(R.drawable.ic_auto_awesome, R.string.zoom_suggest, true, onSuggest)
        PanelAction(R.drawable.ic_add, R.string.zoom_add, true, model::addZoom)
    }
}

private val PlayButtonWidth: Dp = 48.dp

@Composable
private fun ZoomLane(model: StudioEditorModel) {
    val project = model.project
    val timeline = model.timeline
    val laneLabel = stringResource(R.string.zoom_lane)
    Row(Modifier.fillMaxWidth().height(30.dp).semantics { contentDescription = laneLabel }) {
        Spacer(Modifier.width(PlayButtonWidth))
        BoxWithConstraints(Modifier.weight(1f).fillMaxSize()) {
            val handle = TrimTrack.HANDLE_WIDTH.toFloat()
            val track = TrimTrack(timeline.sourceDuration, (maxWidth.value - 2 * handle).toDouble())
            Box(
                Modifier.fillMaxSize()
                    .padding(horizontal = handle.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(Color.White.copy(alpha = 0.06f))
            )
            project.zoomSegments.forEachIndexed { index, zoom ->
                val start = track.position(timeline.sourceTime(zoom.start)).toFloat()
                val end = track.position(timeline.sourceTime(zoom.end)).toFloat()
                val chosen = index == model.selectedZoom
                val label =
                    stringResource(
                        if (zoom.suggested) R.string.zoom_suggested_segment
                        else R.string.zoom_segment,
                        index + 1,
                        CapFormat.timestamp(zoom.start),
                        CapFormat.timestamp(zoom.end),
                    )
                val shape = RoundedCornerShape(7.dp)
                Box(
                    Modifier.offset(x = (handle + start).dp)
                        .width(maxOf(8f, end - start).dp)
                        .fillMaxSize()
                        .padding(vertical = 3.dp)
                        .clip(shape)
                        .then(
                            when {
                                zoom.suggested ->
                                    Modifier.background(
                                            ZoomColor.copy(alpha = if (chosen) 0.34f else 0.14f)
                                        )
                                        .drawBehind {
                                            val stroke = 1.5.dp.toPx()
                                            drawRoundRect(
                                                color = if (chosen) Color.White else ZoomColor,
                                                topLeft = Offset(stroke / 2, stroke / 2),
                                                size =
                                                    Size(
                                                        size.width - stroke,
                                                        size.height - stroke,
                                                    ),
                                                cornerRadius = CornerRadius(6.dp.toPx()),
                                                style =
                                                    Stroke(
                                                        width = stroke,
                                                        pathEffect =
                                                            PathEffect.dashPathEffect(
                                                                floatArrayOf(
                                                                    4.dp.toPx(),
                                                                    3.dp.toPx(),
                                                                )
                                                            ),
                                                    ),
                                            )
                                        }
                                chosen ->
                                    Modifier.background(ZoomColor)
                                        .border(1.5.dp, Color.White, shape)
                                else -> Modifier.background(ZoomColor.copy(alpha = 0.45f))
                            }
                        )
                        .clickable(role = Role.Button) {
                            model.selectZoom(if (chosen) null else index)
                        }
                        .semantics {
                            contentDescription = label
                            selected = chosen
                        },
                    contentAlignment = Alignment.CenterStart,
                ) {
                    Row(
                        Modifier.padding(horizontal = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (zoom.suggested) {
                            Icon(
                                painterResource(R.drawable.ic_auto_awesome),
                                contentDescription = null,
                                modifier = Modifier.padding(end = 3.dp).size(11.dp),
                                tint = if (chosen) Color.White else ZoomColor,
                            )
                        }
                        Text(
                            String.format(Locale.ROOT, "%.1f×", zoom.amount),
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = if (zoom.suggested && !chosen) ZoomColor else Color.White,
                            maxLines = 1,
                        )
                    }
                }
            }
        }
    }
}
