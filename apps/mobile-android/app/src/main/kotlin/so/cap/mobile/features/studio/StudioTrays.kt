package so.cap.mobile.features.studio

import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyHorizontalGrid
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.min
import java.util.Locale
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlinx.coroutines.flow.Flow
import so.cap.kit.AspectRatio
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.CapFormat
import so.cap.kit.DeviceFinish
import so.cap.kit.DeviceStyle
import so.cap.kit.StatusBars
import so.cap.kit.Studio
import so.cap.kit.StudioLayout
import so.cap.kit.StudioLook
import so.cap.kit.StudioProject
import so.cap.kit.StudioTouch
import so.cap.kit.StudioTrack
import so.cap.kit.ZoomSegment
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

/** The way back and the name of a tray, on one line. */
@Composable
internal fun TrayHeader(title: String, onBack: () -> Unit, modifier: Modifier = Modifier) {
    Row(modifier.fillMaxWidth().height(48.dp), verticalAlignment = Alignment.CenterVertically) {
        BackButton(onBack)
        Text(
            title,
            Modifier.semantics { heading() },
            style = CapType.control,
            color = Color.White,
            maxLines = 1,
        )
    }
}

@Composable
private fun <T> TrayTabs(
    tabs: List<Pair<T, String>>,
    selected: T,
    onSelect: (T) -> Unit,
    onBack: () -> Unit,
    tag: String,
) {
    Row(Modifier.fillMaxWidth().height(48.dp), verticalAlignment = Alignment.CenterVertically) {
        BackButton(onBack)
        LazyRow(Modifier.weight(1f).selectableGroup(), contentPadding = PaddingValues(end = 8.dp)) {
            itemsIndexed(tabs) { _, (value, label) ->
                val active = value == selected
                Box(
                    Modifier.height(48.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .selectable(active, role = Role.Tab) { onSelect(value) }
                        .padding(horizontal = 10.dp)
                        .testTag("$tag-${value.toString().lowercase(Locale.ROOT)}"),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        label,
                        style = CapType.control,
                        color = if (active) Color.White else CapTheme.colors.onCanvasSecondary,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

private enum class BackgroundTab(@StringRes val label: Int) {
    Looks(R.string.background_looks),
    Colour(R.string.background_colours),
    Spacing(R.string.background_spacing),
    Frame(R.string.studio_tool_frame),
}

@Composable
internal fun BackgroundTray(
    model: StudioEditorModel,
    stills: StudioStills,
    modifier: Modifier = Modifier,
) {
    val project = model.shown
    val background = project.background
    fun change(next: BackgroundConfiguration) = model.changeShown(project.copy(background = next))
    fun adjust(next: BackgroundConfiguration) = model.adjustShown(project.copy(background = next))
    var tab by rememberSaveable { mutableStateOf(BackgroundTab.Looks) }
    Column(modifier) {
        TrayTabs(
            BackgroundTab.entries.map { it to stringResource(it.label) },
            tab,
            { tab = it },
            model::closePanel,
            "studio-background",
        )
        when (tab) {
            BackgroundTab.Looks -> Looks(model, stills)
            BackgroundTab.Colour ->
                MiniatureStrip(
                    sources().map { (source, label) ->
                        MiniatureChoice(
                            label,
                            listOf(project.copy(background = background.copy(source = source))),
                            background.source == source,
                            "studio-background-source",
                        ) {
                            change(background.copy(source = source))
                        }
                    },
                    stills,
                )
            BackgroundTab.Spacing ->
                Column(
                    Modifier.fillMaxSize()
                        .verticalScroll(rememberScrollState())
                        .padding(horizontal = 20.dp)
                ) {
                    PanelTickSlider(
                        label = stringResource(R.string.background_padding),
                        value = background.padding,
                        range = 0f..StudioTouch.MAX_PADDING.toFloat(),
                        onAdjust = { adjust(background.copy(padding = it)) },
                        onFinished = model::finishAdjusting,
                        modifier = Modifier.testTag("studio-background-padding"),
                    )
                    PanelTickSlider(
                        label = stringResource(R.string.background_rounding),
                        value = background.rounding,
                        range = 0f..60f,
                        onAdjust = { adjust(background.copy(rounding = it)) },
                        onFinished = model::finishAdjusting,
                        modifier = Modifier.testTag("studio-background-rounding"),
                    )
                    PanelTickSlider(
                        label = stringResource(R.string.background_shadow),
                        value = background.shadow,
                        range = 0f..100f,
                        onAdjust = { adjust(background.copy(shadow = it)) },
                        onFinished = model::finishAdjusting,
                        modifier = Modifier.testTag("studio-background-shadow"),
                    )
                }
            BackgroundTab.Frame -> FrameTab(model, project, stills, ::change)
        }
    }
}

/** Complete looks, each on the person's own recording. */
@Composable
internal fun Looks(model: StudioEditorModel, stills: StudioStills, modifier: Modifier = Modifier) {
    val project = model.shown
    val background = project.background
    MiniatureStrip(
        StudioLook.entries.map { look ->
            val next = project.copy(background = look.on(background))
            MiniatureChoice(
                stringResource(look.label),
                listOf(next),
                StudioLook.of(background) == look,
                "studio-look-${look.name.lowercase(Locale.ROOT)}",
            ) {
                model.changeShown(next)
            }
        },
        stills,
        modifier,
    )
}

private val StudioLook.label: Int
    get() =
        when (this) {
            StudioLook.SKY -> R.string.background_sky
            StudioLook.PHONE -> R.string.frame_phone
            StudioLook.PAPER -> R.string.background_paper
            StudioLook.DUSK -> R.string.background_dusk
            StudioLook.NIGHT -> R.string.look_night
            StudioLook.PLAIN -> R.string.look_plain
        }

@Composable
private fun sources(): List<Pair<BackgroundSource, String>> {
    val design =
        DesignWallpaper.entries.map {
            BackgroundSource.Wallpaper(it.id) to
                stringResource(
                    when (it) {
                        DesignWallpaper.Sky -> R.string.background_sky
                        DesignWallpaper.Dusk -> R.string.background_dusk
                        DesignWallpaper.Paper -> R.string.background_paper
                        DesignWallpaper.Ink -> R.string.background_ink
                        DesignWallpaper.Mint -> R.string.background_mint
                        DesignWallpaper.Sand -> R.string.background_sand
                    }
                )
        }
    val photographs =
        Wallpaper.entries.mapIndexed { index, it ->
            BackgroundSource.Wallpaper(it.id) to
                stringResource(R.string.background_wallpaper_name, index + 1)
        }
    val gradients =
        Studio.GRADIENT_PRESETS.mapIndexed { index, it ->
            it to stringResource(R.string.background_gradient_name, index + 1)
        }
    val colours =
        Studio.COLORS.mapIndexed { index, it ->
            BackgroundSource.Color(it) to stringResource(R.string.background_colour_name, index + 1)
        }
    return design + photographs + gradients + colours
}

@Composable
private fun FrameTab(
    model: StudioEditorModel,
    project: StudioProject,
    stills: StudioStills,
    change: (BackgroundConfiguration) -> Unit,
) {
    val background = project.background
    val device = background.device
    fun with(frame: Boolean, line: Boolean, finish: DeviceFinish = device.finish) =
        project.copy(
            background =
                background.copy(device = device.copy(frame = frame, line = line, finish = finish))
        )
    val statusBarKnown =
        model.insets?.let { StatusBars.geometry(it.insets, project.recording.screen) } != null
    val choices =
        listOf(
            Triple(R.string.frame_none, "none", with(frame = false, line = false)),
            Triple(R.string.frame_thin_line, "line", with(frame = false, line = true)),
            Triple(
                R.string.frame_phone_dark,
                "phone-dark",
                with(frame = true, line = false, DeviceFinish.DARK),
            ),
            Triple(
                R.string.frame_phone_light,
                "phone-light",
                with(frame = true, line = false, DeviceFinish.LIGHT),
            ),
        )
    Row(Modifier.fillMaxSize()) {
        MiniatureStrip(
            choices.map { (label, tag, next) ->
                MiniatureChoice(
                    stringResource(label),
                    listOf(next),
                    next.background.device.sameFrame(device),
                    "studio-frame-$tag",
                ) {
                    change(next.background)
                }
            },
            stills,
            Modifier.weight(1f),
        )
        if (!statusBarKnown && !device.frame) return@Row
        Column(
            Modifier.width(168.dp)
                .fillMaxHeight()
                .verticalScroll(rememberScrollState())
                .padding(start = 4.dp, end = 16.dp)
        ) {
            if (statusBarKnown)
                CleanStatusBarRow(
                    checked = device.cleanStatusBar,
                    needsConfirmation =
                        project.recording.insets.any { it.insets.statusBarMayBeAbsent },
                    onChange = {
                        change(background.copy(device = device.copy(cleanStatusBar = it)))
                    },
                    modifier = Modifier.testTag("studio-frame-status-row"),
                )
            if (device.frame)
                PanelSwitchRow(
                    title = stringResource(R.string.device_punch_hole),
                    checked = device.punchHole,
                    onChange = { change(background.copy(device = device.copy(punchHole = it))) },
                    modifier = Modifier.testTag("studio-frame-hole-row"),
                )
        }
    }
}

private fun DeviceStyle.sameFrame(other: DeviceStyle): Boolean =
    frame == other.frame && line == other.line && (!frame || finish == other.finish)

private val AspectRatio.label: Int
    get() =
        when (this) {
            AspectRatio.AUTO -> R.string.reframe_original
            AspectRatio.VERTICAL -> R.string.reframe_vertical
            AspectRatio.SQUARE -> R.string.reframe_square
            AspectRatio.WIDE -> R.string.reframe_wide
            AspectRatio.CLASSIC -> R.string.aspect_classic
            AspectRatio.TALL -> R.string.aspect_tall
        }

private val Shapes =
    listOf(
        AspectRatio.AUTO,
        AspectRatio.VERTICAL,
        AspectRatio.SQUARE,
        AspectRatio.WIDE,
        AspectRatio.TALL,
        AspectRatio.CLASSIC,
    )

@Composable
internal fun ShapeTray(
    model: StudioEditorModel,
    stills: StudioStills,
    modifier: Modifier = Modifier,
) {
    val project = model.project
    Column(modifier) {
        TrayHeader(stringResource(R.string.studio_tool_shape), model::closePanel)
        MiniatureStrip(
            Shapes.map { shape ->
                MiniatureChoice(
                    stringResource(shape.label),
                    listOf(project.copy(aspectRatio = shape)),
                    project.aspectRatio == shape,
                    "studio-shape-${shape.name.lowercase(Locale.ROOT)}",
                ) {
                    model.change(project.copy(aspectRatio = shape))
                }
            },
            stills,
        )
    }
}

internal class MiniatureChoice(
    val label: String,
    /** One picture, or every picture this choice makes. */
    val projects: List<StudioProject>,
    val selected: Boolean,
    val tag: String,
    val onChoose: () -> Unit,
)

private val MiniatureGap = 14.dp
private val MiniatureRing = 3.dp
private val MiniatureWidth = 156.dp

private val StudioProject.shape: Float
    get() = StudioLayout.baseSize(this).let { (it.width / it.height).toFloat() }

/** The person's own frame, once per choice. Tapping one puts it on the picture. */
@Composable
internal fun MiniatureStrip(
    choices: List<MiniatureChoice>,
    stills: StudioStills,
    modifier: Modifier = Modifier,
) {
    BoxWithConstraints(modifier.fillMaxSize()) {
        val wide = choices.first().projects.first().shape
        val chosen = choices.indexOfFirst { it.selected }.coerceAtLeast(0)
        if (maxHeight >= 360.dp) {
            val columns = if (wide > 1.2f) 2 else 3
            val cell = (maxWidth - 32.dp - MiniatureGap * (columns - 1)) / columns
            LazyVerticalGrid(
                GridCells.Fixed(columns),
                Modifier.fillMaxSize().selectableGroup(),
                state = rememberLazyGridState((chosen - columns).coerceAtLeast(0)),
                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(MiniatureGap),
                verticalArrangement = Arrangement.spacedBy(MiniatureGap),
            ) {
                items(
                    choices,
                    span = { GridItemSpan(if (it.projects.size > 1) maxLineSpan else 1) },
                ) { choice ->
                    val first = choice.projects.first().shape
                    MiniatureItem(choice, stills, min(160.dp, (cell - MiniatureRing * 2) / first))
                }
            }
            return@BoxWithConstraints
        }
        val rows = if (wide > 1.2f && maxHeight / LocalDensity.current.fontScale >= 184.dp) 2 else 1
        val name = with(LocalDensity.current) { CapType.caption.lineHeight.toDp() } + 2.dp
        val room = maxHeight / rows - name - MiniatureRing * 2
        val air = min(12.dp, (room - 40.dp).coerceAtLeast(0.dp))
        val picture = min((room - air).coerceIn(40.dp, 160.dp), max(56.dp, MiniatureWidth / wide))
        LazyHorizontalGrid(
            GridCells.Fixed(rows),
            Modifier.fillMaxSize().selectableGroup(),
            state = rememberLazyGridState((chosen - rows).coerceAtLeast(0)),
            contentPadding = PaddingValues(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(MiniatureGap),
        ) {
            items(choices) { MiniatureItem(it, stills, picture) }
        }
    }
}

@Composable
private fun MiniatureItem(choice: MiniatureChoice, stills: StudioStills, picture: Dp) {
    Pictured(choice.label, choice.selected, choice.tag, choice.onChoose) {
        Miniatures(choice.projects, stills, picture)
    }
}

/** A picture with its name under it, and a ring while it is the chosen one. */
@Composable
private fun Pictured(
    label: String,
    chosen: Boolean,
    tag: String,
    onChoose: () -> Unit,
    modifier: Modifier = Modifier,
    picture: @Composable () -> Unit,
) {
    Column(
        modifier
            .clip(RoundedCornerShape(10.dp))
            .selectable(chosen, role = Role.RadioButton, onClick = onChoose)
            .testTag(tag),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Box(
            Modifier.then(
                    if (chosen)
                        Modifier.border(
                            2.dp,
                            Color.White,
                            RoundedCornerShape(6.dp + MiniatureRing),
                        )
                    else Modifier
                )
                .padding(MiniatureRing)
        ) {
            picture()
        }
        Text(
            label,
            Modifier.padding(top = 2.dp),
            style = CapType.caption.monospacedDigit(),
            color = if (chosen) Color.White else CapTheme.colors.onCanvasSecondary,
            maxLines = 1,
        )
    }
}

/** Several pictures share the height of one, each with the same area as the first. */
@Composable
private fun Miniatures(projects: List<StudioProject>, stills: StudioStills, height: Dp) {
    val ratios = projects.map { it.shape }
    Row(
        Modifier.height(height),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.Bottom,
    ) {
        projects.zip(ratios) { project, ratio ->
            StudioMiniature(
                project,
                stills,
                Modifier.height(height * sqrt(ratios.first() / ratio).coerceAtMost(1f))
                    .aspectRatio(ratio)
                    .clip(RoundedCornerShape(6.dp)),
            )
        }
    }
}

/** Every zoom as the part of the recording it shows. The timeline stays, so both can be tapped. */
@Composable
internal fun ZoomTray(
    model: StudioEditorModel,
    onSuggest: () -> Unit,
    frameAt: ((Double) -> Flow<ImageBitmap>)?,
    modifier: Modifier = Modifier,
    /** Off where [ZoomGrid] stands under the row. */
    cards: Boolean = true,
) {
    val project = model.project
    val analysis = model.analysis
    Row(modifier.testTag("studio-zoom-tray"), verticalAlignment = Alignment.CenterVertically) {
        BackButton(model::closePanel)
        LazyRow(
            Modifier.weight(1f).fillMaxHeight(),
            contentPadding = PaddingValues(end = 12.dp),
            horizontalArrangement =
                if (cards) Arrangement.spacedBy(4.dp) else Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (analysis is StudioEditorModel.ZoomAnalysis.Running) {
                item("running") {
                    TrayStatus(
                        stringResource(
                            R.string.zoom_analysing,
                            (analysis.progress * 100).roundToInt(),
                        ),
                        stringResource(R.string.zoom_stop),
                        "studio-zoom-stop",
                        model::stopSuggesting,
                    )
                }
            } else if (project.zoomSegments.isEmpty()) {
                item("empty") {
                    val (text, action) =
                        when (analysis) {
                            is StudioEditorModel.ZoomAnalysis.Failed ->
                                R.string.zoom_analysis_failed to R.string.editor_retry
                            is StudioEditorModel.ZoomAnalysis.Finished ->
                                R.string.zoom_none_found to R.string.zoom_find_again
                            else -> R.string.zoom_none to R.string.zoom_suggest
                        }
                    TrayStatus(
                        stringResource(text),
                        stringResource(action),
                        "studio-zoom-suggest",
                        onSuggest,
                    )
                }
            }
            itemsIndexed(if (cards) project.zoomSegments else emptyList()) { index, zoom ->
                ZoomCard(model, zoom, frameAt) { model.select(TimelineSelection.Zoom(index)) }
            }
            item("add") {
                ActionButton(
                    StudioAction(
                        stringResource(R.string.zoom_add_here),
                        CapIcons.Add,
                        "studio-zoom-add",
                        enabled = !model.isPlaying && project.addingZoom(model.outputTime) != null,
                        onClick = model::addZoom,
                    ),
                    width = 76.dp,
                )
            }
            if (project.zoomSegments.isNotEmpty())
                item("blur") {
                    PanelSwitchRow(
                        stringResource(R.string.export_motion_blur),
                        model.motionBlur,
                        { model.motionBlur = it },
                        Modifier.width(176.dp).testTag("studio-zoom-blur"),
                    )
                }
        }
    }
}

/** Every zoom at once, with the chosen one marked, where there is room under the row. */
@Composable
internal fun ZoomGrid(
    model: StudioEditorModel,
    frameAt: ((Double) -> Flow<ImageBitmap>)?,
    modifier: Modifier = Modifier,
) {
    val zooms = model.project.zoomSegments
    val screen = model.project.recording.screen
    val wide = screen.width.toFloat() / screen.height
    val chosen = model.selectedZoom
    val columns = if (wide > 1.2f) 2 else 3
    val state = rememberLazyGridState(((chosen ?: 0) - columns).coerceAtLeast(0))
    LaunchedEffect(chosen) {
        val seen = state.layoutInfo
        val whole =
            seen.visibleItemsInfo.any {
                it.index == chosen &&
                    it.offset.y >= seen.viewportStartOffset &&
                    it.offset.y + it.size.height <= seen.viewportEndOffset
            }
        if (chosen != null && !whole) state.animateScrollToItem(chosen)
    }
    BoxWithConstraints(modifier.fillMaxSize()) {
        val cell = (maxWidth - 32.dp - MiniatureGap * (columns - 1)) / columns
        val picture = min(160.dp, (cell - MiniatureRing * 2) / wide)
        LazyVerticalGrid(
            GridCells.Fixed(columns),
            Modifier.fillMaxSize().selectableGroup().testTag("studio-zoom-grid"),
            state,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(MiniatureGap),
            verticalArrangement = Arrangement.spacedBy(MiniatureGap),
        ) {
            itemsIndexed(zooms) { index, zoom ->
                val time = CapFormat.timestamp(zoom.start)
                val factor = zoomFactor(zoom)
                val spoken = stringResource(R.string.zoom_spoken, time, factor, zoomPlace(zoom))
                Pictured(
                    "$time  $factor",
                    index == chosen,
                    "studio-zoom-card",
                    { model.select(TimelineSelection.Zoom(index)) },
                    Modifier.semantics { contentDescription = spoken },
                ) {
                    ZoomPicture(model, zoom, frameAt, Modifier.size(picture * wide, picture))
                }
            }
        }
    }
}

private fun zoomFactor(zoom: ZoomSegment) = String.format(Locale.ROOT, "%.1f×", zoom.amount)

/** What the zoom shows of the recording, from its middle. */
@Composable
private fun ZoomPicture(
    model: StudioEditorModel,
    zoom: ZoomSegment,
    frameAt: ((Double) -> Flow<ImageBitmap>)?,
    modifier: Modifier,
) {
    val source = model.timeline.sourceTime(zoom.start + zoom.duration / 2)
    val image by
        produceState<ImageBitmap?>(null, source, frameAt) {
            frameAt?.invoke(source)?.collect { value = it }
        }
    Canvas(modifier.clip(RoundedCornerShape(8.dp))) {
        drawRect(Color.White.copy(alpha = 0.1f))
        image?.let { drawZoomed(it, zoom, model.project.recording.screen) }
    }
}

@Composable
internal fun TrayStatus(
    text: String,
    action: String?,
    tag: String,
    onAction: () -> Unit,
    width: Dp = 196.dp,
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
            text,
            Modifier.width(width * LocalDensity.current.fontScale.coerceIn(1f, 1.5f)),
            style = CapType.caption,
            color = CapTheme.colors.onCanvasSecondary,
            maxLines = 3,
        )
        if (action != null)
            CapButton(
                action,
                onAction,
                Modifier.testTag(tag),
                CapButtonStyle.Plain,
                CapButtonSize.Medium,
            )
    }
}

@Composable
private fun ZoomCard(
    model: StudioEditorModel,
    zoom: ZoomSegment,
    frameAt: ((Double) -> Flow<ImageBitmap>)?,
    onClick: () -> Unit,
) {
    val time = CapFormat.timestamp(zoom.start)
    val factor = zoomFactor(zoom)
    val place = zoomPlace(zoom)
    val label = stringResource(R.string.zoom_spoken, time, factor, place)
    Row(
        Modifier.fillMaxHeight()
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .semantics(mergeDescendants = true) { contentDescription = label }
            .testTag("studio-zoom-card")
            .padding(horizontal = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        val screen = model.project.recording.screen
        val width = (52.dp * screen.width / screen.height).coerceIn(44.dp, 80.dp)
        ZoomPicture(model, zoom, frameAt, Modifier.size(width, 52.dp))
        Column {
            Text(time, style = CapType.secondary.monospacedDigit(), color = Color.White)
            Text(
                factor,
                style = CapType.caption.monospacedDigit(),
                color = CapTheme.colors.onCanvasSecondary,
            )
        }
    }
}

/**
 * The recording at the zoom's own strength, with its focus as near the middle as the edges allow.
 */
private fun DrawScope.drawZoomed(image: ImageBitmap, zoom: ZoomSegment, track: StudioTrack) {
    val fill = maxOf(size.width / track.width, size.height / track.height) * zoom.amount.toFloat()
    val whole = Size(track.width * fill, track.height * fill)
    fun start(focus: Double, length: Float, room: Float) =
        (room / 2 - focus.toFloat() * length).coerceIn(room - length, 0f)
    val left = start(zoom.x, whole.width, size.width)
    val top = start(zoom.y, whole.height, size.height)
    clipRect { drawCropped(image, Rect(Offset(left, top), whole)) }
}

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
