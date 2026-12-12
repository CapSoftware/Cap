package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.roundToInt
import so.cap.kit.AspectRatio
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.CameraConfiguration
import so.cap.kit.CameraShape
import so.cap.kit.DeviceFinish
import so.cap.kit.DeviceStyle
import so.cap.kit.Studio
import so.cap.kit.ZoomCause
import so.cap.kit.ZoomSegment
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapSwitchTrack
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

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
) {
    var kind by rememberSaveable(background.source) { mutableStateOf(background.source.kind()) }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        PanelTextChoices(
            options = SourceKind.entries.map { it to stringResource(it.label) },
            selected = kind,
            onSelect = { kind = it },
            tag = "studio-background-source",
        )
        when (kind) {
            SourceKind.Wallpaper -> WallpaperChoices(background, onChange)
            SourceKind.Gradient -> GradientChoices(background, onChange)
            SourceKind.Color -> ColourChoices(background, onChange)
        }
        PanelTickSlider(
            label = stringResource(R.string.background_padding),
            value = background.padding,
            range = 0f..40f,
            format = { "${it.roundToInt()}%" },
            onAdjust = { onAdjust(background.copy(padding = it)) },
            onFinished = onAdjusted,
            modifier = Modifier.testTag("studio-background-padding"),
        )
        PanelTickSlider(
            label = stringResource(R.string.background_rounding),
            value = background.rounding,
            range = 0f..100f,
            onAdjust = { onAdjust(background.copy(rounding = it)) },
            onFinished = onAdjusted,
            modifier = Modifier.testTag("studio-background-rounding"),
        )
        PanelTickSlider(
            label = stringResource(R.string.background_shadow),
            value = background.shadow,
            range = 0f..100f,
            format = { "${it.roundToInt()}%" },
            onAdjust = { onAdjust(background.copy(shadow = it)) },
            onFinished = onAdjusted,
            modifier = Modifier.testTag("studio-background-shadow"),
        )
        if (aspectRatio != null) {
            Text(
                text = stringResource(R.string.background_aspect),
                color = CapTheme.colors.textSecondary,
                style = CapType.body,
                modifier = Modifier.padding(top = 4.dp),
            )
            PanelTextChoices(
                options = AspectRatio.entries.map { it to stringResource(it.label) },
                selected = aspectRatio,
                onSelect = onAspectRatio,
                tag = "studio-background-aspect",
            )
        }
    }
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
private fun WallpaperChoices(
    background: BackgroundConfiguration,
    onChange: (BackgroundConfiguration) -> Unit,
) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val gap = 12.dp - SwatchRing * 2
        val count = Studio.WALLPAPER_PRESETS.size
        val fit =
            ((maxWidth + SwatchRing * 2 - gap * (count - 1)) / count - SwatchRing * 2).coerceIn(
                40.dp,
                48.dp,
            )
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(bottom = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(gap),
        ) {
            Studio.WALLPAPER_PRESETS.forEach { source ->
                WallpaperSwatch(
                    source = source,
                    selected = background.source == source,
                    size = fit,
                    onClick = { onChange(background.copy(source = source)) },
                )
            }
        }
    }
}

private val SwatchRing = 4.dp
private val InkEdge = Color(0xFF3A3A3A)

@Composable
private fun WallpaperSwatch(
    source: BackgroundSource.Wallpaper,
    selected: Boolean,
    size: Dp,
    onClick: () -> Unit,
) {
    val wallpaper = DesignWallpaper.of(source.id)
    val label =
        wallpaper?.let { stringResource(it.label) }
            ?: stringResource(R.string.background_swatch, 1, 1)
    val shape = RoundedCornerShape(12.dp)
    Box(
        Modifier.size(size + SwatchRing * 2)
            .clip(RoundedCornerShape(16.dp))
            .selectable(selected = selected, onClick = onClick, role = Role.RadioButton)
            .semantics {
                contentDescription = label
                this.selected = selected
            }
            .then(
                if (selected) {
                    Modifier.border(2.dp, CapTheme.colors.editorText, RoundedCornerShape(16.dp))
                } else Modifier
            ),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(size)
                .clip(shape)
                .then(
                    if (wallpaper == DesignWallpaper.Ink) Modifier.border(1.dp, InkEdge, shape)
                    else Modifier
                )
        ) {
            if (wallpaper != null) {
                Canvas(Modifier.fillMaxSize()) { drawDesignWallpaperSwatch(wallpaper) }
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

@Composable
private fun GradientChoices(
    background: BackgroundConfiguration,
    onChange: (BackgroundConfiguration) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(top = 6.dp, bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Studio.GRADIENT_PRESETS.forEachIndexed { index, gradient ->
            CapColorSwatch(
                label = stringResource(R.string.background_gradient_name, index + 1),
                selected = background.source == gradient,
                onClick = { onChange(background.copy(source = gradient)) },
                brush = gradientBrush(gradient),
                size = 48,
            )
        }
    }
}

@Composable
private fun ColourChoices(
    background: BackgroundConfiguration,
    onChange: (BackgroundConfiguration) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(top = 6.dp, bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Studio.COLORS.forEachIndexed { index, rgb ->
            val source = BackgroundSource.Color(rgb)
            CapColorSwatch(
                label = stringResource(R.string.background_colour_name, index + 1),
                selected = background.source == source,
                onClick = { onChange(background.copy(source = source)) },
                color = Color(rgb.argb),
                size = 48,
            )
        }
    }
}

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
        EditorMessage(stringResource(R.string.camera_none))
        return
    }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        PanelSwitchRow(
            title = stringResource(R.string.camera_show),
            checked = !camera.hide,
            onChange = { onChange(camera.copy(hide = !it)) },
            modifier = Modifier.testTag("studio-camera-hide-row"),
        )
        if (camera.hide) {
            Text(
                stringResource(R.string.camera_hide_scope),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
            return@Column
        }
        PanelTextChoices(
            options = ShapeOption.entries.map { it to stringResource(it.label) },
            selected = camera.shapeOption(),
            onSelect = { onChange(camera.with(it)) },
            tag = "studio-camera-shape",
        )
        PanelTickSlider(
            label = stringResource(R.string.camera_size),
            value = camera.size,
            range = 10f..50f,
            onAdjust = { onAdjust(camera.copy(size = it)) },
            onFinished = onAdjusted,
            format = { "${it.roundToInt()}%" },
            modifier = Modifier.testTag("studio-camera-size"),
        )
        PanelSwitchRow(
            title = stringResource(R.string.camera_mirror),
            checked = camera.mirror,
            onChange = { onChange(camera.copy(mirror = it)) },
            modifier = Modifier.testTag("studio-camera-mirror-row"),
        )
        Text(
            stringResource(R.string.camera_drag_hint),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
    }
}

@Composable
internal fun PanelSwitchRow(
    title: String,
    checked: Boolean,
    onChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    enabled: Boolean = true,
) {
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .clip(RoundedCornerShape(12.dp))
            .toggleable(
                value = checked,
                enabled = enabled,
                role = Role.Switch,
                onValueChange = onChange,
            )
            .padding(vertical = 6.dp)
            .alpha(if (enabled) 1f else 0.65f),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = Color.White, style = CapType.bodyText)
            if (subtitle != null)
                Text(subtitle, color = CapTheme.colors.onCanvasSecondary, style = CapType.secondary)
        }
        CapSwitchTrack(checked)
    }
}

@Composable
internal fun <T> PanelTextChoices(
    options: List<Pair<T, String>>,
    selected: T,
    onSelect: (T) -> Unit,
    tag: String,
    modifier: Modifier = Modifier,
    id: ((T) -> String)? = null,
) {
    val measurer = rememberTextMeasurer()
    val style = CapType.secondary.copy(fontWeight = FontWeight.Medium)
    val labelWidth = options.maxOf { measurer.measure(it.second, style, maxLines = 1).size.width }
    val shape = RoundedCornerShape(12.dp)
    BoxWithConstraints(
        modifier.fillMaxWidth().clip(shape).background(CapTheme.colors.selectedTray).padding(4.dp)
    ) {
        val columns =
            editorColumns(maxWidth, with(LocalDensity.current) { labelWidth.toDp() }, options.size)
        Column(Modifier.fillMaxWidth().selectableGroup()) {
            options.chunked(columns).forEach { row ->
                Row(Modifier.fillMaxWidth()) {
                    row.forEach { (value, label) ->
                        val active = value == selected
                        val key =
                            id?.invoke(value) ?: label.lowercase(Locale.ROOT).replace(' ', '-')
                        Box(
                            Modifier.weight(1f)
                                .heightIn(min = 48.dp)
                                .clip(RoundedCornerShape(9.dp))
                                .background(if (active) CapTheme.colors.link else Color.Transparent)
                                .selectable(
                                    active,
                                    role = Role.RadioButton,
                                    onClick = { onSelect(value) },
                                )
                                .padding(2.dp)
                                .testTag("$tag-$key"),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                label,
                                color = if (active) CapTheme.colors.viewer else Color.White,
                                style = style,
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun PanelTickSlider(
    label: String,
    value: Double,
    range: ClosedFloatingPointRange<Float>,
    onAdjust: (Double) -> Unit,
    onFinished: () -> Unit,
    modifier: Modifier = Modifier,
    step: Double = 1.0,
    format: (Double) -> String = { it.roundToInt().toString() },
) {
    val currentOnAdjust by rememberUpdatedState(onAdjust)
    val currentOnFinished by rememberUpdatedState(onFinished)
    val display = format(value)
    val colors = CapTheme.colors
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val fraction =
        ((value.toFloat() - range.start) / (range.endInclusive - range.start)).coerceIn(0f, 1f)
    val control =
        modifier
            .heightIn(min = 48.dp)
            .semantics {
                contentDescription = label
                stateDescription = display
                progressBarRangeInfo = ProgressBarRangeInfo(value.toFloat().coerceIn(range), range)
                setProgress { target ->
                    currentOnAdjust(target.coerceIn(range).toDouble())
                    currentOnFinished()
                    true
                }
            }
            .onKeyEvent { event ->
                if (event.type != KeyEventType.KeyDown) return@onKeyEvent false
                val direction =
                    when (event.key) {
                        Key.DirectionLeft -> if (rtl) 1 else -1
                        Key.DirectionRight -> if (rtl) -1 else 1
                        Key.DirectionUp -> 1
                        Key.DirectionDown -> -1
                        else -> return@onKeyEvent false
                    }
                currentOnAdjust(
                    (value + direction * step).coerceIn(
                        range.start.toDouble(),
                        range.endInclusive.toDouble(),
                    )
                )
                currentOnFinished()
                true
            }
            .focusable()
            .pointerInput(range, rtl) {
                detectTapGestures {
                    currentOnAdjust(
                        tickValue(if (rtl) size.width - it.x else it.x, size.width, range)
                    )
                    currentOnFinished()
                }
            }
            .pointerInput(range, rtl) {
                detectHorizontalDragGestures(
                    onDragEnd = { currentOnFinished() },
                    onDragCancel = { currentOnFinished() },
                ) { change, _ ->
                    change.consume()
                    val x = change.position.x
                    currentOnAdjust(tickValue(if (rtl) size.width - x else x, size.width, range))
                }
            }
            .drawBehind {
                val y = center.y
                val x = size.width * if (rtl) 1f - fraction else fraction
                drawLine(
                    Color.White.copy(alpha = 0.28f),
                    Offset(0f, y),
                    Offset(size.width, y),
                    2.dp.toPx(),
                )
                drawLine(
                    colors.link,
                    Offset(if (rtl) size.width else 0f, y),
                    Offset(x, y),
                    2.dp.toPx(),
                )
                drawCircle(Color.White, 8.dp.toPx(), Offset(x, y))
            }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        if (maxWidth / LocalDensity.current.fontScale < 265.dp) {
            Column(Modifier.fillMaxWidth()) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(label, Modifier.weight(1f), color = Color.White, style = CapType.bodyText)
                    Text(
                        display,
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.secondary.monospacedDigit(),
                    )
                }
                Box(Modifier.fillMaxWidth().padding(horizontal = 8.dp).then(control))
            }
        } else {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(label, Modifier.weight(0.36f), color = Color.White, style = CapType.bodyText)
                Box(Modifier.weight(0.49f).then(control))
                Text(
                    display,
                    Modifier.weight(0.23f),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary.monospacedDigit(),
                    textAlign = TextAlign.End,
                )
            }
        }
    }
}

private fun tickValue(x: Float, width: Int, range: ClosedFloatingPointRange<Float>): Double {
    if (width <= 0) return range.start.toDouble()
    val fraction = (x / width).coerceIn(0f, 1f)
    return (range.start + (range.endInclusive - range.start) * fraction).toDouble()
}

private enum class FrameOption(@StringRes val label: Int) {
    None(R.string.frame_none),
    Phone(R.string.frame_phone),
    Line(R.string.frame_thin_line),
}

private fun DeviceStyle.option(): FrameOption =
    when {
        frame -> FrameOption.Phone
        line -> FrameOption.Line
        else -> FrameOption.None
    }

@Composable
fun FramePanel(
    device: DeviceStyle,
    statusBarKnown: Boolean,
    onChange: (DeviceStyle) -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        PanelTextChoices(
            options = FrameOption.entries.map { it to stringResource(it.label) },
            selected = device.option(),
            onSelect = { option ->
                onChange(
                    device.copy(
                        frame = option == FrameOption.Phone,
                        line = option == FrameOption.Line,
                    )
                )
            },
            tag = "studio-frame-kind",
        )
        if (device.frame) {
            EditorPicker(
                title = stringResource(R.string.device_finish),
                options =
                    DeviceFinish.entries.map {
                        it to
                            stringResource(
                                when (it) {
                                    DeviceFinish.LIGHT -> R.string.device_finish_light
                                    DeviceFinish.DARK -> R.string.device_finish_dark
                                }
                            )
                    },
                selected = device.finish,
                onSelect = { onChange(device.copy(finish = it)) },
                tag = "studio-frame-finish",
            )
            PanelSwitchRow(
                title = stringResource(R.string.device_punch_hole),
                checked = device.punchHole,
                onChange = { onChange(device.copy(punchHole = it)) },
                modifier = Modifier.testTag("studio-frame-hole-row"),
            )
        }
        PanelSwitchRow(
            title = stringResource(R.string.device_status_bar),
            subtitle = stringResource(R.string.device_status_bar_detail),
            checked = device.cleanStatusBar && statusBarKnown,
            enabled = statusBarKnown,
            onChange = { onChange(device.copy(cleanStatusBar = it)) },
            modifier = Modifier.testTag("studio-frame-status-row"),
        )
        if (!statusBarKnown) {
            Text(
                text = stringResource(R.string.device_status_bar_unknown),
                color = CapTheme.colors.textSecondary,
                style = CapType.metadata,
            )
        }
    }
}

@Composable
fun ReframePanel(model: StudioEditorModel, modifier: Modifier = Modifier) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        val formats =
            listOf(
                ExportFormat.ORIGINAL,
                ExportFormat.SQUARE,
                ExportFormat.WIDE,
                ExportFormat.VERTICAL,
            )
        PanelTextChoices(
            options = formats.map { it to stringResource(it.label) },
            selected = ExportFormat.of(model.reframe),
            onSelect = {
                model.showReframe(it.aspects.single())
                model.exportAll(false)
            },
            id = { it.name.lowercase(Locale.ROOT) },
            tag = "studio-reframe",
        )
        PanelSwitchRow(
            title = stringResource(R.string.reframe_export_all),
            subtitle =
                if (model.exportAll) stringResource(R.string.reframe_export_all_detail) else null,
            checked = model.exportAll,
            onChange = model::exportAll,
            modifier = Modifier.testTag("studio-reframe-all-row"),
        )
        Text(
            text = stringResource(R.string.reframe_explanation),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
    }
}

@Composable
fun ZoomPanel(model: StudioEditorModel, onSuggest: () -> Unit, modifier: Modifier = Modifier) {
    val project = model.project
    val selectedIndex =
        model.selectedZoom?.takeIf {
            !model.isPlaying &&
                project.zoomSegments.getOrNull(it)?.contains(model.outputTime) == true
        }
    val selected = selectedIndex?.let { project.zoomSegments[it] }
    val analysis = model.analysis
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (project.zoomSegments.isNotEmpty()) {
            val zooms = project.zoomSegments
            val (one, many) =
                when {
                    !zooms.all { it.suggested } ->
                        R.string.zoom_count_manual_one to R.string.zoom_count_manual
                    zooms.all { it.cause == ZoomCause.TAP } ->
                        R.string.zoom_count_suggestions_one to R.string.zoom_count_suggestions
                    else -> R.string.zoom_count_found_one to R.string.zoom_count_found
                }
            Text(
                stringResource(
                    R.string.studio_zoom_summary,
                    zooms.size,
                    stringResource(if (zooms.size == 1) one else many),
                ),
                color = Color.White,
                style = CapType.secondary,
                modifier = Modifier.padding(vertical = 4.dp),
            )
        }
        when {
            analysis is StudioEditorModel.ZoomAnalysis.Running -> {
                EditorMessage(
                    stringResource(R.string.zoom_analysing, (analysis.progress * 100).toInt())
                )
                EditorProgress(analysis.progress, Modifier.testTag("studio-zoom-analysis"))
                EditorAction(
                    stringResource(R.string.zoom_stop),
                    model::stopSuggesting,
                    Modifier.fillMaxWidth().testTag("studio-zoom-stop"),
                    foreground = CapTheme.colors.link,
                )
            }
            analysis is StudioEditorModel.ZoomAnalysis.Failed ->
                EditorMessage(
                    stringResource(R.string.zoom_failed_title),
                    stringResource(R.string.zoom_analysis_failed),
                )
            project.zoomSegments.isEmpty() -> {
                if (analysis is StudioEditorModel.ZoomAnalysis.Finished && analysis.found == 0) {
                    EditorMessage(
                        stringResource(R.string.zoom_none_title),
                        stringResource(R.string.zoom_none_found),
                    )
                } else
                    EditorMessage(
                        stringResource(R.string.zoom_suggest),
                        stringResource(R.string.zoom_find_detail),
                    )
            }
        }
        if (project.zoomSegments.isEmpty() && analysis !is StudioEditorModel.ZoomAnalysis.Running) {
            EditorAction(
                stringResource(
                    when (analysis) {
                        is StudioEditorModel.ZoomAnalysis.Failed -> R.string.editor_retry
                        is StudioEditorModel.ZoomAnalysis.Finished -> R.string.zoom_find_again
                        else -> R.string.zoom_suggest
                    }
                ),
                onSuggest,
                Modifier.fillMaxWidth().testTag("studio-zoom-suggest"),
                background = CapTheme.colors.action,
            )
        }
        project.zoomSegments.forEachIndexed { index, zoom ->
            ZoomRow(
                zoom = zoom,
                selected = index == selectedIndex,
                onMoveFocus = model::focusZoom,
                onSelect = {
                    if (model.isPlaying) model.pause()
                    model.seek(zoom.start)
                    model.selectZoom(index)
                },
                onKeep = {
                    if (model.isPlaying) model.pause()
                    model.selectZoom(index)
                    model.keepZoom()
                },
                onRemove = {
                    if (model.isPlaying) model.pause()
                    model.selectZoom(index)
                    model.deleteZoom()
                },
            )
        }
        if (selected != null) {
            Text(
                stringResource(R.string.zoom_focus_hint),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
                modifier = Modifier.padding(vertical = 4.dp),
            )
        }
        if (project.zoomSegments.isEmpty() && analysis is StudioEditorModel.ZoomAnalysis.Running)
            return@Column
        FlowRow(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            EditorAction(
                label =
                    stringResource(
                        R.string.zoom_add_at,
                        so.cap.kit.CapFormat.timestamp(model.outputTime),
                    ),
                onClick = model::addZoom,
                enabled =
                    !model.isPlaying &&
                        !model.isScrubbing &&
                        project.addingZoom(model.outputTime) != null,
                icon = R.drawable.ic_studio_zoom,
                foreground = CapTheme.colors.link,
                modifier = Modifier.testTag("studio-zoom-add"),
            )
            val suggestions = project.zoomSegments.count { it.suggested }
            if (suggestions > 1) {
                EditorAction(
                    stringResource(
                        if (suggestions == 2) R.string.zoom_keep_both else R.string.zoom_keep_all
                    ),
                    model::keepAllZooms,
                    Modifier.testTag("studio-zoom-keep-all"),
                    background = CapTheme.colors.action,
                )
            } else if (
                project.zoomSegments.isNotEmpty() &&
                    suggestions == 0 &&
                    analysis !is StudioEditorModel.ZoomAnalysis.Running
            ) {
                EditorAction(
                    stringResource(R.string.zoom_suggest),
                    onSuggest,
                    Modifier.testTag("studio-zoom-suggest"),
                    background = CapTheme.colors.action,
                )
            }
        }
        if (selected == null) return@Column
        PanelTickSlider(
            label = stringResource(R.string.zoom_amount),
            value = selected.amount,
            range = Studio.MIN_ZOOM_AMOUNT.toFloat()..Studio.MAX_ZOOM_AMOUNT.toFloat(),
            onAdjust = {
                val index = model.selectedZoom ?: return@PanelTickSlider
                model.adjust(project.replacingZoom(index, selected.copy(amount = it)))
            },
            onFinished = model::finishAdjusting,
            step = 0.1,
            format = { String.format(Locale.ROOT, "%.1f×", it) },
            modifier = Modifier.testTag("studio-zoom-amount"),
        )
    }
}

@Composable
private fun zoomLabel(zoom: ZoomSegment): String =
    stringResource(
        when (zoom.cause) {
            ZoomCause.TAP -> R.string.zoom_tap_label
            ZoomCause.ACTIVITY -> R.string.zoom_activity_label
            null ->
                if (zoom.suggested) R.string.zoom_suggested_label else R.string.zoom_manual_label
        },
        zoomPlace(zoom),
    )

@Composable
internal fun zoomPlace(zoom: ZoomSegment): String {
    fun third(value: Double) =
        when {
            value < 1.0 / 3 -> 0
            value > 2.0 / 3 -> 2
            else -> 1
        }
    return stringResource(ZoomPlaces[third(zoom.y) * 3 + third(zoom.x)])
}

private val ZoomPlaces =
    listOf(
        R.string.zoom_place_top_left,
        R.string.zoom_place_top,
        R.string.zoom_place_top_right,
        R.string.zoom_place_left,
        R.string.zoom_place_centre,
        R.string.zoom_place_right,
        R.string.zoom_place_bottom_left,
        R.string.zoom_place_bottom,
        R.string.zoom_place_bottom_right,
    )

@Composable
private fun ZoomRow(
    zoom: ZoomSegment,
    selected: Boolean,
    onMoveFocus: (Double, Double) -> Unit,
    onSelect: () -> Unit,
    onKeep: () -> Unit,
    onRemove: () -> Unit,
) {
    val time = so.cap.kit.CapFormat.timestamp(zoom.start)
    val label = zoomLabel(zoom)
    val factor = String.format(Locale.ROOT, "%.1f×", zoom.amount)
    val moves =
        if (selected) {
            listOf(
                CustomAccessibilityAction(stringResource(R.string.zoom_focus_left)) {
                    onMoveFocus(zoom.x - 0.1, zoom.y)
                    true
                },
                CustomAccessibilityAction(stringResource(R.string.zoom_focus_right)) {
                    onMoveFocus(zoom.x + 0.1, zoom.y)
                    true
                },
                CustomAccessibilityAction(stringResource(R.string.zoom_focus_up)) {
                    onMoveFocus(zoom.x, zoom.y - 0.1)
                    true
                },
                CustomAccessibilityAction(stringResource(R.string.zoom_focus_down)) {
                    onMoveFocus(zoom.x, zoom.y + 0.1)
                    true
                },
            )
        } else emptyList()
    BoxWithConstraints(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(if (selected) CapTheme.colors.selectedTray else Color.Transparent)
    ) {
        val compact = maxWidth / LocalDensity.current.fontScale < 340.dp || time.length > 5
        Row(
            Modifier.fillMaxWidth().heightIn(min = 64.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            FlowRow(
                Modifier.weight(1f)
                    .heightIn(min = 48.dp)
                    .semantics { customActions = moves }
                    .selectable(selected, onClick = onSelect, role = Role.Button)
                    .padding(horizontal = 6.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                maxItemsInEachRow = if (compact) 1 else 3,
            ) {
                Text(time, color = CapTheme.colors.link, style = CapType.timeLink)
                Text(label, color = Color.White, style = CapType.bodyText)
                Text(
                    factor,
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary.monospacedDigit(),
                )
            }
            if (zoom.suggested) {
                val keep = stringResource(R.string.zoom_keep_suggestion, time)
                EditorAction(
                    stringResource(R.string.zoom_keep),
                    onKeep,
                    Modifier.semantics { contentDescription = keep },
                    foreground = CapTheme.colors.link,
                )
            }
            EditorIcon(
                R.drawable.ic_delete,
                stringResource(R.string.zoom_use_switch, time),
                true,
                onRemove,
            )
        }
    }
}
