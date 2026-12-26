package so.cap.mobile.features.studio

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredHeight
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import so.cap.kit.StudioFrame
import so.cap.kit.StudioLayout
import so.cap.kit.StudioZoom
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.toastsStandHere

/** What the picture is made of: the live players, or a still in a test. */
class StudioPicture(
    val screen: @Composable (Modifier) -> Unit,
    val camera: (@Composable (Modifier) -> Unit)? = null,
    val captions: StageCaptions? = null,
    val stills: StudioStills = StudioStills.NONE,
    /** The recording is still on its way here from the page it was made on. */
    val arriving: Boolean = false,
    /** The recording at a source time, for thumbnails, better as it goes. */
    val frameAt: ((Double) -> Flow<ImageBitmap>)? = null,
)

/** The parts of the editor that are built elsewhere. Each lays out from the size it is given. */
class StudioSlots(
    val timeline: @Composable (Modifier) -> Unit,
    /** Draws its own title row: search, progress and the way back share it. */
    val words: @Composable (Modifier) -> Unit,
    val captions: @Composable (Modifier) -> Unit,
    val export: @Composable (Modifier) -> Unit,
    /** The bottom row while Hide is open. Without it the tool is not offered. */
    val hide: (@Composable (Modifier) -> Unit)? = null,
    /** Drawn over the recording, inside the zoom. Read the zoom only while drawing. */
    val stage: (@Composable (StudioFrame, () -> StudioZoom) -> Unit)? = null,
)

private val StudioEditorModel.Tool.tray: StudioTraySize
    get() =
        when (this) {
            StudioEditorModel.Tool.BACKGROUND,
            StudioEditorModel.Tool.SHAPE -> StudioTraySize.COVER
            StudioEditorModel.Tool.WORDS -> StudioTraySize.READ
            StudioEditorModel.Tool.ZOOM,
            StudioEditorModel.Tool.CAPTIONS,
            StudioEditorModel.Tool.CAMERA,
            StudioEditorModel.Tool.HIDE -> StudioTraySize.ROW
        }

@Composable
fun StudioEditorScreen(
    model: StudioEditorModel,
    export: StudioExportModel,
    picture: StudioPicture,
    slots: StudioSlots,
    onClose: () -> Unit,
    onSuggestZooms: () -> Unit,
    onExport: () -> Unit,
    onRetrySave: (() -> Unit)? = null,
) {
    var full by rememberSaveable(model) { mutableStateOf(false) }
    val exporting = export.isOpen && export.stage == StudioExportModel.Stage.EXPORTING
    val back: () -> Unit = {
        when {
            exporting -> onClose()
            export.isOpen -> export.dismiss()
            full -> full = false
            model.tool != null -> model.closePanel()
            model.selection != TimelineSelection.Nothing -> model.select(TimelineSelection.Nothing)
            else -> onClose()
        }
    }
    // The cross leaves whatever is open. A tool has its own way back.
    val leave = if (export.isOpen && !exporting) export::dismiss else onClose
    BackHandler(onBack = back)
    val statusBarPreview = remember { mutableStateOf(false) }
    CapMediaTheme {
        CompositionLocalProvider(LocalStatusBarPreview provides statusBarPreview) {
            BoxWithConstraints(
                Modifier.fillMaxSize()
                    .background(CapTheme.colors.canvas)
                    .windowInsetsPadding(WindowInsets.safeDrawing)
                    .testTag("studio-editor")
            ) {
                val window =
                    with(LocalDensity.current) {
                        LocalWindowInfo.current.containerSize.height.toDp()
                    }
                val sizesFit = headerSizes(StudioPlan.tools(maxWidth, maxHeight, full)) != null
                val tray =
                    when {
                        export.isOpen ->
                            when {
                                export.stage != StudioExportModel.Stage.CHOOSING ->
                                    StudioTraySize.COVER
                                sizesFit -> StudioTraySize.TALL
                                else -> StudioTraySize.TEXT
                            }
                        else -> model.tool?.tray ?: StudioTraySize.ROW
                    }
                val plan =
                    StudioPlan(
                        maxWidth,
                        maxHeight,
                        minOf(window, maxHeight * 1.12f),
                        tray,
                        LocalDensity.current.fontScale,
                        full,
                        StudioLayout.baseSize(model.project).let {
                            (it.width / it.height).toFloat()
                        },
                    )
                val ratio = StudioLayout.baseSize(model.project).let { it.width / it.height }
                val room = Triple(tray, full, ratio)
                val bottom = settling(plan.bottom, room)
                val header = settling(plan.header, room)
                val bench: @Composable (Modifier) -> Unit = { modifier ->
                    Bench(
                        model,
                        export,
                        picture,
                        slots,
                        onSuggestZooms,
                        plan,
                        modifier,
                    )
                }
                val transport: @Composable () -> Unit = {
                    StudioTransport(
                        model,
                        full,
                        { full = !full },
                        Modifier.toastsStandHere().fillMaxWidth().height(plan.transport),
                        enabled = !exporting,
                    )
                }
                Column(Modifier.fillMaxSize()) {
                    Row(Modifier.weight(1f).fillMaxWidth()) {
                        Column(Modifier.weight(1f).fillMaxHeight()) {
                            if (!plan.beside)
                                Header(model, export, leave, onExport, Modifier.height(header))
                            Box(Modifier.weight(1f).fillMaxWidth().testTag("studio-preview")) {
                                Stage(
                                    model,
                                    export,
                                    picture,
                                    slots,
                                    full,
                                    Modifier.fillMaxSize()
                                        .padding(
                                            horizontal = if (full) 0.dp else 16.dp,
                                            vertical = if (full) 0.dp else 4.dp,
                                        ),
                                )
                                Notes(
                                    model,
                                    onRetrySave.takeUnless { export.isOpen },
                                    Modifier.align(Alignment.BottomCenter).padding(12.dp),
                                )
                            }
                            if (plan.transportUnderPicture) transport()
                        }
                        if (plan.beside) {
                            Column(Modifier.width(plan.pane).fillMaxHeight()) {
                                Header(model, export, leave, onExport, Modifier.height(plan.header))
                                if (plan.filmBesidePicture) SideFilm(plan.timeline, slots.timeline)
                                val settled = if (plan.filmBesidePicture) plan.underFilm else 0.dp
                                bench(Modifier.fillMaxWidth().weight(1f).atLeast(settled))
                            }
                        }
                    }
                    if (!plan.transportUnderPicture) transport()
                    when {
                        !plan.beside -> bench(Modifier.fillMaxWidth().height(bottom))
                        plan.roomy -> slots.timeline(Modifier.fillMaxWidth().height(plan.timeline))
                    }
                }
            }
        }
    }
}

/**
 * Goes to [target] on a spring when [room] is given out anew. The keyboard moves by itself, so its
 * changes are followed at once: a spring behind it would squeeze the picture and let it go again.
 */
@Composable
private fun settling(target: Dp, room: Any): Dp {
    val behind = remember { Animatable(0f) }
    val last = remember { Settled(room, target) }
    val start = (last.shown - target).takeIf { last.room != room }
    LaunchedEffect(room) {
        if (start == null) return@LaunchedEffect
        behind.snapTo(start.value)
        behind.animateTo(0f, CapMotion.smooth(0.5f))
    }
    // Read in the first frame too, or nothing would be drawn again when the spring sets off.
    val left = behind.value.dp
    val shown = target + (start ?: left)
    SideEffect {
        last.room = room
        last.shown = shown
    }
    return shown
}

private class Settled(var room: Any, var shown: Dp)

/** Takes [height] before there is room for it, so what is inside moves up without being resized. */
private fun Modifier.atLeast(height: Dp) = layout { measurable, constraints ->
    val tall = maxOf(constraints.maxHeight, height.roundToPx())
    val placeable = measurable.measure(constraints.copy(minHeight = tall, maxHeight = tall))
    layout(placeable.width, constraints.maxHeight) { placeable.place(0, 0) }
}

/**
 * The timeline beside the picture, which gives its lanes to a tray and folds away for the words.
 */
@Composable
private fun SideFilm(height: Dp, timeline: @Composable (Modifier) -> Unit) {
    val shown by animateDpAsState(height, CapMotion.smooth(), label = "studio side film")
    if (shown > 0.dp)
        Box(Modifier.fillMaxWidth().height(shown).clipToBounds()) {
            timeline(Modifier.fillMaxWidth().requiredHeight(max(shown, StudioPlan.FILM_ALONE)))
        }
}

@Composable
private fun Header(
    model: StudioEditorModel,
    export: StudioExportModel,
    onClose: () -> Unit,
    onExport: () -> Unit,
    modifier: Modifier,
) {
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val guessed = headerSizes(maxWidth)
        Row(
            Modifier.fillMaxSize().padding(start = 4.dp, end = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val sheet = export.isOpen && export.stage != StudioExportModel.Stage.EXPORTING
            CapIconButton(
                if (sheet) CapIcons.Back else CapIcons.Close,
                stringResource(
                    if (sheet) R.string.studio_back_to_editing else R.string.studio_close
                ),
                onClose,
            )
            AnimatedContent(
                export.stage.takeIf { export.isOpen },
                Modifier.weight(1f),
                transitionSpec = {
                    fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade())
                },
                contentAlignment = Alignment.CenterEnd,
                label = "studio header",
            ) { stage ->
                when (stage) {
                    null -> EditActions(model, onExport)
                    StudioExportModel.Stage.CHOOSING ->
                        ExportQualityChoice(
                            export,
                            guessed,
                            Modifier.padding(start = 4.dp, end = 4.dp),
                        )
                    else -> Unit
                }
            }
        }
    }
}

@Composable
private fun EditActions(model: StudioEditorModel, onExport: () -> Unit) {
    Row(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.End,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        TakenBack(model.note, Modifier.weight(1f))
        CapIconButton(
            CapIcons.Undo,
            model.undoChange?.let {
                stringResource(R.string.timeline_undo_change, stringResource(it.label))
            } ?: stringResource(R.string.studio_undo),
            model::undo,
            enabled = model.canUndo,
        )
        CapIconButton(
            CapIcons.Redo,
            model.redoChange?.let {
                stringResource(R.string.timeline_redo_change, stringResource(it.label))
            } ?: stringResource(R.string.studio_redo),
            model::redo,
            enabled = model.canRedo,
        )
        Spacer(Modifier.width(8.dp))
        CapButton(
            stringResource(R.string.studio_export),
            onExport,
            Modifier.testTag("studio-export"),
            size = CapButtonSize.Medium,
        )
    }
}

/** What Undo or Redo just did, beside the button that did it. */
@Composable
private fun TakenBack(note: StudioEditorModel.Note?, modifier: Modifier) {
    val said =
        when (note) {
            is StudioEditorModel.Note.Undone ->
                stringResource(R.string.timeline_undone, stringResource(note.change.label))
            is StudioEditorModel.Note.Redone ->
                stringResource(R.string.timeline_redone, stringResource(note.change.label))
            else -> null
        }
    AnimatedContent(
        said,
        modifier.semantics { liveRegion = LiveRegionMode.Polite },
        transitionSpec = { fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade()) },
        contentAlignment = Alignment.CenterEnd,
        label = "taken back",
    ) { words ->
        if (words != null)
            Text(
                words,
                Modifier.fillMaxWidth().padding(horizontal = 4.dp),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
                textAlign = TextAlign.End,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
    }
}

@Composable
private fun Stage(
    model: StudioEditorModel,
    export: StudioExportModel,
    picture: StudioPicture,
    slots: StudioSlots,
    full: Boolean,
    modifier: Modifier,
) {
    val project = model.shown
    val touch = remember(model) { StudioTouchActions(model) }
    val framing = remember(touch) { FramingTouch(touch) }
    val choosing = export.isOpen && export.stage == StudioExportModel.Stage.CHOOSING
    val sweep = rememberExportSweep(export)
    val hiding =
        model.tool == StudioEditorModel.Tool.HIDE ||
            (model.selection is TimelineSelection.Hidden && !model.isPlaying)
    val previewBar = LocalStatusBarPreview.current.value
    val aim =
        model.selectedZoom
            ?.let { model.project.zoomSegments.getOrNull(it) }
            ?.takeIf { !full && !model.isPlaying && !export.isOpen }
    val insets by remember(model) { derivedStateOf { model.insets } }
    // Read while drawing, which can happen a frame before a new selection is composed.
    val aiming by
        rememberUpdatedState({
            model.selectedZoom != null && !full && !model.isPlaying && !export.isOpen
        })
    val zoom = remember(model) { { model.zoomBefore?.takeIf { aiming() } ?: model.zoom } }
    LaunchedEffect(aim == null) { if (aim == null) model.zoomBefore = null }
    StudioStage(
        project =
            if (previewBar) project.copy(background = project.background.withCleanStatusBar())
            else project,
        zoom = if (previewBar || hiding) Unzoomed else zoom,
        modifier = modifier,
        aim = aim,
        touch =
            when {
                full || hiding || previewBar -> null
                choosing -> framing
                export.isOpen -> null
                else -> touch
            },
        cameraSelected = model.selection == TimelineSelection.Camera && !full,
        camera = picture.camera.takeUnless { hiding },
        captions = picture.captions.takeUnless { hiding },
        insets = insets,
        layer = slots.stage.takeIf { hiding && !full && !export.isOpen },
        sweep = sweep,
        arriving = picture.arriving,
        screen = picture.screen,
    )
}

private val Unzoomed = { StudioZoom.NONE }

private sealed interface BenchRow {
    data object Tools : BenchRow

    data object Zooms : BenchRow

    data object Captions : BenchRow

    data object Hide : BenchRow

    data class Selected(val selection: TimelineSelection) : BenchRow
}

/** The timeline and the row under it, and the trays that come up over them. */
@Composable
private fun Bench(
    model: StudioEditorModel,
    export: StudioExportModel,
    picture: StudioPicture,
    slots: StudioSlots,
    onSuggestZooms: () -> Unit,
    plan: StudioPlan,
    modifier: Modifier,
) {
    val tool = model.tool
    val over = tool?.takeIf {
        it.tray != StudioTraySize.ROW || (plan.roomy && it == StudioEditorModel.Tool.CAPTIONS)
    }
    val covered = export.isOpen || over != null
    // What leaves is gone before the next comes, so the tools are never read through a tray.
    val uncovered =
        animateFloatAsState(
            if (covered) 0f else 1f,
            if (covered) tween(LEAVES) else tween(COMES, LEAVES),
            label = "bench",
        )
    val rest =
        when {
            tool == StudioEditorModel.Tool.ZOOM -> BenchRow.Zooms
            tool == StudioEditorModel.Tool.CAPTIONS && over == null -> BenchRow.Captions
            tool == StudioEditorModel.Tool.HIDE && slots.hide != null -> BenchRow.Hide
            model.selection != TimelineSelection.Nothing -> BenchRow.Selected(model.selection)
            else -> BenchRow.Tools
        }
    Box(modifier) {
        Column(
            Modifier.align(if (plan.beside) Alignment.TopCenter else Alignment.BottomCenter)
                .fillMaxWidth()
                .graphicsLayer { alpha = uncovered.value }
                .then(if (covered) Modifier.clearAndSetSemantics {} else Modifier)
        ) {
            if (!plan.beside) slots.timeline(Modifier.fillMaxWidth().height(plan.timeline))
            AnimatedContent(
                rest,
                Modifier.fillMaxWidth().height(plan.row),
                transitionSpec = {
                    (fadeIn(CapMotion.fade()) +
                        slideInVertically(CapMotion.smooth(IntOffset(1, 1))) {
                            it / 6
                        }) togetherWith fadeOut(CapMotion.fade())
                },
                contentKey = {
                    if (it is BenchRow.Selected) it.selection::class else it::class
                },
                label = "studio row",
            ) { shown ->
                val fill = Modifier.fillMaxSize()
                when (shown) {
                    BenchRow.Tools -> StudioToolRow(model, slots.hide != null, fill)
                    BenchRow.Zooms ->
                        ZoomTray(model, onSuggestZooms, picture.frameAt, fill, cards = !plan.roomy)
                    BenchRow.Captions -> slots.captions(fill)
                    BenchRow.Hide -> slots.hide?.invoke(fill)
                    is BenchRow.Selected -> StudioSelectionRow(model, shown.selection, fill)
                }
            }
            if (plan.roomy)
                Crossfade(
                    model.project.zoomSegments.isNotEmpty() &&
                        (tool == StudioEditorModel.Tool.ZOOM || model.selectedZoom != null),
                    Modifier.weight(1f).clipToBounds(),
                    CapMotion.fade(),
                    label = "studio pane",
                ) { zooms ->
                    if (zooms) ZoomGrid(model, picture.frameAt) else Looks(model, picture.stills)
                }
        }
        AnimatedContent(
            if (export.isOpen) null to true else over to false,
            Modifier.fillMaxSize(),
            transitionSpec = {
                // The bench makes room for Words and takes it with it. A slide or a size of its own
                // would run behind, and cut its last line in two at the foot of the screen.
                val carried =
                    StudioEditorModel.Tool.WORDS in listOf(initialState.first, targetState.first)
                val below = { height: Int -> if (carried) 0 else height / 8 }
                (fadeIn(tween(COMES, LEAVES)) +
                    slideInVertically(CapMotion.smooth(IntOffset(1, 1)), below)) togetherWith
                    (fadeOut(tween(LEAVES)) +
                        slideOutVertically(CapMotion.smooth(IntOffset(1, 1)), below)) using
                    null
            },
            label = "studio tray",
        ) { (shown, exports) ->
            val fill =
                Modifier.fillMaxSize()
                    .background(CapTheme.colors.canvas)
                    .pointerInput(Unit) {}
                    .testTag("studio-panel")
            when {
                exports -> slots.export(fill)
                shown == StudioEditorModel.Tool.BACKGROUND ->
                    BackgroundTray(model, picture.stills, fill)
                shown == StudioEditorModel.Tool.SHAPE -> ShapeTray(model, picture.stills, fill)
                shown == StudioEditorModel.Tool.WORDS -> slots.words(fill)
                shown == StudioEditorModel.Tool.CAPTIONS -> slots.captions(fill)
                // Nothing is as large as a tray, or the one that leaves would drift to the middle.
                else -> Spacer(Modifier.fillMaxSize())
            }
        }
    }
}

/** What Cap did on its own, or could not do, over the foot of the picture. */
@Composable
private fun Notes(model: StudioEditorModel, onRetrySave: (() -> Unit)?, modifier: Modifier) {
    val note = model.note
    val timing = LocalAccessibilityManager.current
    LaunchedEffect(note) {
        if (note == null) return@LaunchedEffect
        val offers = note is StudioEditorModel.Note.Prepared
        val millis = if (offers) NOTE_MILLIS else SAID_MILLIS
        delay(
            timing?.calculateRecommendedTimeoutMillis(
                millis,
                containsIcons = false,
                containsText = true,
                containsControls = offers,
            ) ?: millis
        )
        model.dismissNote()
    }
    val over = note.takeUnless {
        it is StudioEditorModel.Note.Undone || it is StudioEditorModel.Note.Redone
    }
    var last by remember { mutableStateOf(over) }
    if (over != null && over != last) last = over
    AnimatedVisibility(
        over != null || onRetrySave != null,
        modifier,
        enter =
            fadeIn(CapMotion.fade()) +
                slideInVertically(CapMotion.smooth(IntOffset(1, 1))) { it / 2 },
        exit =
            fadeOut(CapMotion.fade()) +
                slideOutVertically(CapMotion.smooth(IntOffset(1, 1))) { it / 2 },
    ) {
        val failed = onRetrySave != null
        val offers = failed || last is StudioEditorModel.Note.Prepared
        Row(
            Modifier.clip(RoundedCornerShape(12.dp))
                .background(CapTheme.colors.panel)
                .padding(start = 16.dp, end = if (offers) 8.dp else 16.dp)
                .semantics { liveRegion = LiveRegionMode.Polite }
                .testTag("studio-note"),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val text =
                if (failed) stringResource(R.string.studio_save_failed)
                else
                    when (val shown = last) {
                        is StudioEditorModel.Note.Prepared ->
                            when {
                                shown.zooms == 0 -> stringResource(R.string.studio_end_left_out)
                                shown.endLeftOut ->
                                    pluralStringResource(
                                        R.plurals.studio_zooms_added_end_left_out,
                                        shown.zooms,
                                        shown.zooms,
                                    )
                                else ->
                                    pluralStringResource(
                                        R.plurals.studio_zooms_added,
                                        shown.zooms,
                                        shown.zooms,
                                    )
                            }
                        else -> ""
                    }
            Text(
                text,
                Modifier.weight(1f, fill = false).padding(vertical = 12.dp),
                color = Color.White,
                style = CapType.secondary,
            )
            if (!offers) return@Row
            Spacer(Modifier.width(8.dp))
            EditorAction(
                stringResource(if (failed) R.string.editor_retry else R.string.studio_undo),
                { if (onRetrySave != null) onRetrySave() else model.undoNote() },
                Modifier.testTag("studio-note-action"),
                foreground = CapTheme.colors.link,
            )
        }
    }
}

private const val LEAVES = 70
private const val COMES = 130
private const val NOTE_MILLIS = 8_000L
private const val SAID_MILLIS = 2_000L
