package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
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
import so.cap.kit.SocialAspect
import so.cap.kit.Studio
import so.cap.kit.ZoomCause
import so.cap.kit.ZoomSegment
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapSwitch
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
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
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
                36.dp,
                48.dp,
            )
        Row(
            Modifier.offset(x = -SwatchRing).padding(bottom = 4.dp),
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
        Box(modifier.fillMaxWidth().padding(32.dp), contentAlignment = Alignment.Center) {
            Text(
                stringResource(R.string.camera_none),
                color = CapTheme.colors.textSecondary,
                style = CapType.body,
            )
        }
        return
    }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            text = stringResource(R.string.camera_drag_hint),
            color = CapTheme.colors.textSecondary,
            style = CapType.metadata,
            modifier = Modifier.padding(bottom = 4.dp),
        )
        PanelTickSlider(
            label = stringResource(R.string.camera_size),
            value = camera.size,
            range = 10f..50f,
            onAdjust = { onAdjust(camera.copy(size = it)) },
            onFinished = onAdjusted,
            modifier = Modifier.testTag("studio-camera-size"),
        )
        PanelTextChoices(
            options = ShapeOption.entries.map { it to stringResource(it.label) },
            selected = camera.shapeOption(),
            onSelect = { onChange(camera.with(it)) },
            tag = "studio-camera-shape",
        )
        PanelSwitchRow(
            title = stringResource(R.string.camera_mirror),
            checked = camera.mirror,
            onChange = { onChange(camera.copy(mirror = it)) },
            modifier = Modifier.testTag("studio-camera-mirror-row"),
        )
        PanelSwitchRow(
            title = stringResource(R.string.camera_hide),
            subtitle = stringResource(R.string.camera_hide_scope),
            checked = camera.hide,
            onChange = { onChange(camera.copy(hide = it)) },
            bottomBorder = true,
            modifier = Modifier.testTag("studio-camera-hide-row"),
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
    bottomBorder: Boolean = false,
) {
    val hairline = CapTheme.colors.editorHairline
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = if (subtitle == null) 60.dp else 68.dp)
            .drawBehind {
                drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx())
                if (bottomBorder) {
                    drawLine(
                        hairline,
                        Offset(0f, size.height),
                        Offset(size.width, size.height),
                        1.dp.toPx(),
                    )
                }
            }
            .alpha(if (enabled) 1f else 0.45f),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
            Text(title, color = CapTheme.colors.editorText, style = CapType.rowTitle)
            if (subtitle != null) {
                Text(
                    subtitle,
                    color = CapTheme.colors.textSecondary,
                    style = CapType.metadata.monospacedDigit(),
                )
            }
        }
        CapSwitch(
            checked = checked,
            onCheckedChange = onChange,
            enabled = enabled,
            contentDescription = title,
        )
    }
}

@Composable
internal fun SwitchRow(
    @StringRes label: Int,
    checked: Boolean,
    enabled: Boolean = true,
    onChange: (Boolean) -> Unit,
) {
    PanelSwitchRow(
        title = stringResource(label),
        checked = checked,
        onChange = onChange,
        enabled = enabled,
    )
}

@Composable
internal fun <T> PanelTextChoices(
    options: List<Pair<T, String>>,
    selected: T,
    onSelect: (T) -> Unit,
    tag: String,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).heightIn(min = 48.dp),
        horizontalArrangement = Arrangement.spacedBy(22.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        options.forEach { (value, label) ->
            val chosen = value == selected
            Box(
                Modifier.height(44.dp)
                    .widthIn(min = 44.dp)
                    .selectable(
                        selected = chosen,
                        onClick = { onSelect(value) },
                        role = Role.RadioButton,
                    )
                    .testTag("$tag-${label.lowercase(Locale.ROOT).replace(' ', '-')}"),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    label,
                    color =
                        if (chosen) CapTheme.colors.editorText else CapTheme.colors.textSecondary,
                    style =
                        CapType.body.copy(
                            fontWeight =
                                if (chosen) androidx.compose.ui.text.font.FontWeight.SemiBold
                                else androidx.compose.ui.text.font.FontWeight.Medium
                        ),
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
internal fun PanelTextButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    tag: String? = null,
) {
    Box(
        modifier
            .height(44.dp)
            .widthIn(min = 44.dp)
            .alpha(if (enabled) 1f else 0.35f)
            .then(if (tag == null) Modifier else Modifier.testTag(tag))
            .then(if (enabled) Modifier.clickable(onClick = onClick) else Modifier),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, color = CapTheme.colors.editorText, style = CapType.bodyStrong, maxLines = 1)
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
    val currentValue by rememberUpdatedState(value)
    val currentOnAdjust by rememberUpdatedState(onAdjust)
    val currentOnFinished by rememberUpdatedState(onFinished)
    Column(
        modifier
            .fillMaxWidth()
            .onKeyEvent { event ->
                if (event.type != KeyEventType.KeyDown) return@onKeyEvent false
                val direction =
                    when (event.key) {
                        Key.DirectionLeft,
                        Key.DirectionDown -> -1.0
                        Key.DirectionRight,
                        Key.DirectionUp -> 1.0
                        else -> return@onKeyEvent false
                    }
                currentOnAdjust(
                    (currentValue + direction * step).coerceIn(
                        range.start.toDouble(),
                        range.endInclusive.toDouble(),
                    )
                )
                currentOnFinished()
                true
            }
            .focusable()
            .semantics {
                contentDescription = label
                progressBarRangeInfo = ProgressBarRangeInfo(value.toFloat().coerceIn(range), range)
                stateDescription = format(value)
                setProgress { target ->
                    currentOnAdjust(
                        target
                            .toDouble()
                            .coerceIn(range.start.toDouble(), range.endInclusive.toDouble())
                    )
                    currentOnFinished()
                    true
                }
            }
            .pointerInput(range) {
                detectTapGestures {
                    currentOnAdjust(tickValue(it.x, size.width, range))
                    currentOnFinished()
                }
            }
            .pointerInput(range) {
                detectHorizontalDragGestures(
                    onDragEnd = currentOnFinished,
                    onDragCancel = currentOnFinished,
                ) { change, _ ->
                    change.consume()
                    currentOnAdjust(tickValue(change.position.x, size.width, range))
                }
            }
    ) {
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.Bottom,
        ) {
            Text(label, color = CapTheme.colors.textSecondary, style = CapType.body)
            Text(
                format(value),
                color = CapTheme.colors.editorText,
                style = CapType.sliderValue.monospacedDigit(),
            )
        }
        Box(Modifier.fillMaxWidth().height(28.dp), contentAlignment = Alignment.BottomStart) {
            PanelTickStrip(
                fraction =
                    ((value - range.start.toDouble()) / (range.endInclusive - range.start))
                        .toFloat()
                        .coerceIn(0f, 1f),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

private fun tickValue(x: Float, width: Int, range: ClosedFloatingPointRange<Float>): Double {
    if (width <= 0) return range.start.toDouble()
    val fraction = (x / width).coerceIn(0f, 1f)
    return (range.start + (range.endInclusive - range.start) * fraction).toDouble()
}

@Composable
private fun PanelTickStrip(fraction: Float, modifier: Modifier = Modifier) {
    val tickColor = CapTheme.colors.mutedControl
    val indexColor = CapTheme.colors.blue
    Canvas(modifier.height(22.dp)) {
        val spacing = 8.dp.toPx()
        var x = 0f
        while (x <= size.width) {
            drawLine(
                tickColor,
                Offset(x, size.height - 10.dp.toPx()),
                Offset(x, size.height),
                1.dp.toPx(),
            )
            x += spacing
        }
        val lineWidth = 2.dp.toPx()
        val centre = (size.width * fraction).coerceIn(lineWidth / 2, size.width - lineWidth / 2)
        drawRoundRect(
            indexColor,
            topLeft = Offset(centre - lineWidth / 2, 0f),
            size = Size(lineWidth, size.height),
            cornerRadius = CornerRadius(lineWidth / 2),
        )
    }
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
    Column(modifier, verticalArrangement = Arrangement.spacedBy(10.dp)) {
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
            PanelTextChoices(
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
            bottomBorder = true,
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
        val labels = SocialAspect.entries.map { stringResource(ExportFormat.of(it).label) }
        val measurer = rememberTextMeasurer()
        BoxWithConstraints(Modifier.fillMaxWidth().heightIn(min = 64.dp)) {
            val style = CapType.bigOption.monospacedDigit()
            val gap = with(LocalDensity.current) { REFRAME_GAP.toPx() }
            val scale =
                remember(labels, constraints.maxWidth, style) {
                    val natural =
                        labels.sumOf { measurer.measure(it, style).size.width } +
                            gap * (labels.size - 1)
                    (constraints.maxWidth / natural).coerceAtMost(1f)
                }
            val fitted =
                style.copy(fontSize = style.fontSize * scale, lineHeight = style.lineHeight * scale)
            Row(
                Modifier.fillMaxWidth().heightIn(min = 64.dp),
                horizontalArrangement = Arrangement.spacedBy(REFRAME_GAP * scale),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SocialAspect.entries.forEachIndexed { index, aspect ->
                    val selected = model.reframe == aspect
                    Text(
                        labels[index],
                        color =
                            if (selected) CapTheme.colors.editorText
                            else CapTheme.colors.mutedControl,
                        style = fitted,
                        maxLines = 1,
                        softWrap = false,
                        modifier =
                            Modifier.selectable(
                                    selected = selected,
                                    onClick = {
                                        model.showReframe(aspect)
                                        model.exportAll(false)
                                    },
                                    role = Role.RadioButton,
                                )
                                .testTag("studio-reframe-" + aspect.name.lowercase(Locale.ROOT)),
                    )
                }
            }
        }
        Text(
            text = stringResource(R.string.reframe_explanation),
            color = CapTheme.colors.textSecondary,
            style = CapType.metadata,
        )
        PanelSwitchRow(
            title = stringResource(R.string.reframe_export_all),
            subtitle = stringResource(R.string.reframe_export_all_detail),
            checked = model.exportAll,
            onChange = model::exportAll,
            bottomBorder = true,
            modifier = Modifier.testTag("studio-reframe-all-row"),
        )
        if (model.reframe != null || model.exportAll) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                PanelTextButton(
                    text = stringResource(R.string.reframe_original),
                    onClick = {
                        model.showReframe(null)
                        model.exportAll(false)
                    },
                    tag = "studio-reframe-original",
                )
            }
        }
    }
}

private val REFRAME_GAP = 28.dp

@Composable
fun ZoomPanel(model: StudioEditorModel, onSuggest: () -> Unit, modifier: Modifier = Modifier) {
    val project = model.project
    val selectedIndex = model.selectedZoom
    val selected = selectedIndex?.let { project.zoomSegments.getOrNull(it) }
    val analysis = model.analysis
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        ZoomSummary(project.zoomSegments)
        if (analysis is StudioEditorModel.ZoomAnalysis.Running)
            ZoomAnalysisRow(analysis.progress, model::stopSuggesting)
        if (project.zoomSegments.isEmpty()) {
            Text(
                text =
                    when (analysis) {
                        is StudioEditorModel.ZoomAnalysis.Failed ->
                            stringResource(R.string.zoom_analysis_failed)
                        is StudioEditorModel.ZoomAnalysis.Finished ->
                            if (analysis.found == 0) stringResource(R.string.zoom_none_found)
                            else stringResource(R.string.zoom_empty_hint)
                        else -> stringResource(R.string.zoom_empty_hint)
                    },
                color = CapTheme.colors.textSecondary,
                style = CapType.metadata,
                modifier = Modifier.padding(top = 2.dp, bottom = 6.dp),
            )
        } else {
            project.zoomSegments.forEachIndexed { index, zoom ->
                ZoomRow(
                    zoom = zoom,
                    selected = index == selectedIndex,
                    onSelect = { model.selectZoom(if (index == selectedIndex) null else index) },
                    onKeep = {
                        model.selectZoom(index)
                        model.keepZoom()
                    },
                    onRemove = {
                        model.selectZoom(index)
                        model.deleteZoom()
                    },
                )
            }
        }
        if (selected != null) {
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
        FlowRow(
            Modifier.fillMaxWidth().padding(vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(26.dp),
        ) {
            val suggestions = project.zoomSegments.any { it.suggested }
            if (suggestions) {
                PanelTextButton(
                    text = stringResource(R.string.zoom_keep_all),
                    onClick = model::keepAllZooms,
                    tag = "studio-zoom-keep-all",
                )
            }
            PanelTextButton(
                text = stringResource(R.string.studio_undo),
                onClick = model::undo,
                enabled = model.canUndo,
                tag = "studio-zoom-undo",
            )
            PanelTextButton(
                text =
                    stringResource(
                        R.string.zoom_add_at,
                        so.cap.kit.CapFormat.timestamp(model.outputTime),
                    ),
                onClick = model::addZoom,
                tag = "studio-zoom-add",
            )
            if (!suggestions && analysis !is StudioEditorModel.ZoomAnalysis.Running) {
                PanelTextButton(
                    text = stringResource(R.string.zoom_suggest),
                    onClick = onSuggest,
                    tag = "studio-zoom-suggest",
                )
            }
        }
        Text(
            text = stringResource(R.string.zoom_focus_hint),
            color = CapTheme.colors.textSecondary,
            style = CapType.metadata,
        )
    }
}

@Composable
private fun ZoomAnalysisRow(progress: Float, onStop: () -> Unit) {
    val hairline = CapTheme.colors.editorHairline
    Column(
        Modifier.fillMaxWidth()
            .drawBehind { drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx()) }
            .padding(vertical = 8.dp)
            .testTag("studio-zoom-analysis")
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(R.string.zoom_analysing, (progress * 100).toInt()),
                Modifier.weight(1f),
                color = CapTheme.colors.editorText,
                style = CapType.body,
            )
            PanelTextButton(stringResource(R.string.zoom_stop), onStop, tag = "studio-zoom-stop")
        }
        Box(Modifier.fillMaxWidth().padding(top = 8.dp).height(2.dp).background(hairline)) {
            Box(
                Modifier.fillMaxWidth(progress.coerceIn(0f, 1f))
                    .height(2.dp)
                    .background(CapTheme.colors.blue)
            )
        }
    }
}

@Composable
internal fun ZoomSummary(zooms: List<ZoomSegment>) {
    if (zooms.isEmpty()) return
    val found = zooms.all { it.suggested }
    Row(verticalAlignment = Alignment.Bottom) {
        Text(
            zooms.size.toString(),
            color = CapTheme.colors.editorText,
            style = CapType.largeMetric.monospacedDigit(),
        )
        val (one, many) =
            when {
                !found -> R.string.zoom_count_manual_one to R.string.zoom_count_manual
                zooms.all { it.cause == ZoomCause.TAP } ->
                    R.string.zoom_count_suggestions_one to R.string.zoom_count_suggestions
                else -> R.string.zoom_count_found_one to R.string.zoom_count_found
            }
        Text(
            stringResource(if (zooms.size == 1) one else many),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
            modifier = Modifier.padding(start = 10.dp, bottom = 4.dp),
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
internal fun ZoomRow(
    zoom: ZoomSegment,
    selected: Boolean,
    onSelect: () -> Unit,
    onKeep: () -> Unit,
    onRemove: () -> Unit,
) {
    val hairline = CapTheme.colors.editorHairline
    val time = so.cap.kit.CapFormat.timestamp(zoom.start)
    val foreground = CapTheme.colors.editorText
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 52.dp)
            .drawBehind { drawLine(hairline, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx()) }
            .clickable(onClick = onSelect)
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            time,
            color = if (selected) CapTheme.colors.blue else foreground,
            style = CapType.bodyStrong.monospacedDigit(),
        )
        Text(
            zoomLabel(zoom),
            Modifier.weight(1f),
            color = foreground,
            style = CapType.body,
            maxLines = 1,
        )
        Text(
            String.format(Locale.ROOT, "%.1f×", zoom.amount),
            color = foreground,
            style = CapType.bodyStrong.monospacedDigit(),
        )
        if (zoom.suggested) {
            val keep = stringResource(R.string.zoom_keep_suggestion, time)
            PanelTextButton(
                text = stringResource(R.string.zoom_keep),
                onClick = onKeep,
                modifier = Modifier.semantics { contentDescription = keep },
            )
        }
        CapSwitch(
            checked = true,
            onCheckedChange = { if (!it) onRemove() },
            contentDescription = stringResource(R.string.zoom_use_switch, time),
        )
    }
}
