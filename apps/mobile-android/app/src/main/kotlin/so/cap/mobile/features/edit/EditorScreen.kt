package so.cap.mobile.features.edit

import android.animation.ValueAnimator
import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedContentTransitionScope
import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.foundation.text.appendInlineContent
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.Placeholder
import androidx.compose.ui.text.PlaceholderVerticalAlign
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapConfirm
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.capTime
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.designsystem.thumbnailBucket
import so.cap.mobile.designsystem.toastsStandHere
import so.cap.mobile.features.cap.StageMessage

enum class EditorOutcome {
    Cancelled,
    Saved,
    Restored,
}

private enum class EditorSheet {
    Discard,
    Restore,
    Facts,
}

/**
 * [poster] stands where the video goes until its first frame is there. [page] lets the words go
 * before the picture when the screen closes, and the picture is the one with [pictureKey] on the
 * page the editor was opened from.
 */
@Composable
fun EditorScreen(
    model: EditorModel,
    preview: RemotePreview?,
    onFinished: (EditorOutcome) -> Unit,
    poster: @Composable () -> Unit = {},
    page: AnimatedVisibilityScope? = null,
    pictureKey: String? = null,
) {
    LaunchedEffect(model) { model.load() }
    DisposableEffect(model) { onDispose { model.close() } }
    LaunchedEffect(model, model.outcome) { model.takeOutcome()?.let(onFinished) }
    var sheet by rememberSaveable { mutableStateOf<EditorSheet?>(null) }
    val cancel = {
        when (model.leaving()) {
            EditorModel.Leaving.Now -> onFinished(EditorOutcome.Cancelled)
            EditorModel.Leaving.AskFirst -> sheet = EditorSheet.Discard
            EditorModel.Leaving.NotYet -> Unit
        }
    }
    BackHandler(onBack = cancel)
    CapMediaTheme {
        Column(Modifier.fillMaxSize().background(CapTheme.colors.canvas).safeDrawingPadding()) {
            TopBar(model, cancel, Modifier.editorWords(page))
            Editor(model, preview, poster, page, pictureKey, onSheet = { sheet = it })
        }
        when (sheet) {
            EditorSheet.Discard ->
                CapConfirm(
                    title = stringResource(R.string.editor_discard_title),
                    body = stringResource(R.string.editor_discard_message),
                    act = stringResource(R.string.editor_discard),
                    onAct = { onFinished(EditorOutcome.Cancelled) },
                    onDismiss = { sheet = null },
                )
            EditorSheet.Restore ->
                CapConfirm(
                    title = stringResource(R.string.editor_restore_title),
                    body = stringResource(R.string.editor_restore_message),
                    act = stringResource(R.string.editor_restore),
                    onAct = { model.restoreOriginal() },
                    onDismiss = { sheet = null },
                )
            EditorSheet.Facts -> Facts(model, { sheet = EditorSheet.Restore }, { sheet = null })
            null -> Unit
        }
    }
}

@Composable
fun EditorPicture(picture: ImageBitmap) {
    Image(picture, null, Modifier.fillMaxSize(), contentScale = ContentScale.FillBounds)
}

/** The Cap's own picture, the size the video will be, until its first frame is there. */
@Composable
fun EditorPoster(cap: CapSummary) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val width = with(LocalDensity.current) { maxWidth.toPx() }
        val request =
            SafeUrl.media(cap.thumbnailUrl, LocalCapEnvironment.current)?.let { url ->
                RemoteImageRequest(
                    url,
                    cap.thumbnailCacheKey
                        ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}",
                    thumbnailBucket(width),
                )
            }
        RemoteImage(request, Modifier.fillMaxSize()) {}
    }
}

@Composable
private fun TopBar(model: EditorModel, onCancel: () -> Unit, modifier: Modifier) {
    val steady = !model.isSaving && !model.isTrimming && !model.isScrubbing
    Row(
        modifier.fillMaxWidth().heightIn(min = 60.dp).padding(start = 4.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CapIconButton(
            CapIcons.Close,
            stringResource(R.string.action_cancel),
            onCancel,
            enabled = !model.isSaving,
        )
        Title(Modifier.weight(1f).padding(horizontal = 4.dp))
        if (model.phase is EditorModel.Phase.Failed) return@Row
        CapIconButton(
            CapIcons.Undo,
            stringResource(R.string.editor_undo),
            model::undo,
            enabled = steady && model.canUndo,
        )
        CapIconButton(
            CapIcons.Redo,
            stringResource(R.string.editor_redo),
            model::redo,
            enabled = steady && model.canRedo,
        )
        CapButton(
            stringResource(R.string.editor_save),
            { model.save() },
            Modifier.padding(start = 8.dp),
            size = CapButtonSize.Medium,
            enabled = steady && model.hasChanges && model.problem != EditorModel.Problem.Changed,
            loading = model.isSaving,
        )
    }
}

/** The title in the largest form that fits: smaller, then shorter, and never missing. */
@Composable
private fun Title(modifier: Modifier) {
    val full = stringResource(R.string.remote_edit_title)
    val short = stringResource(R.string.remote_edit_title_short)
    val forms = listOf(full to CapType.heading, full to CapType.rowTitle, short to CapType.heading)
    val measurer = rememberTextMeasurer()
    BoxWithConstraints(modifier, contentAlignment = Alignment.CenterStart) {
        val (text, style) =
            forms.firstOrNull { (text, style) ->
                measurer.measure(text, style, maxLines = 1).size.width <= constraints.maxWidth
            } ?: (short to CapType.rowTitle)
        Text(
            text,
            Modifier.semantics {
                heading()
                contentDescription = full
            },
            style = style,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun Editor(
    model: EditorModel,
    preview: RemotePreview?,
    poster: @Composable () -> Unit,
    page: AnimatedVisibilityScope?,
    pictureKey: String?,
    onSheet: (EditorSheet) -> Unit,
) {
    val motion = remember(model) { CutMotion(model) }
    FollowCuts(model, motion, isStill = remember { !ValueAnimator.areAnimatorsEnabled() })
    val failed = (model.phase as? EditorModel.Phase.Failed)?.message
    val picture: @Composable (Modifier) -> Unit = { modifier ->
        Picture(model, preview, poster, page, pictureKey, failed, modifier.padding(vertical = 8.dp))
    }
    // What can't be used goes, and leaves its room so that the picture stays where it was.
    val usable = if (failed == null) Modifier else Modifier.alpha(0f).clearAndSetSemantics {}
    val film: @Composable () -> Unit = {
        CutTimeline(
            model,
            motion,
            preview?.film,
            preview?.sound,
            preview?.opening,
            preview?.aspect ?: (16f / 9f),
            enabled = !model.isSaving && model.phase == EditorModel.Phase.Ready,
        )
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val isShort = maxHeight < 440.dp
        if (maxWidth >= 1000.dp && !isShort && maxWidth > maxHeight) {
            Column(Modifier.fillMaxSize()) {
                picture(Modifier.weight(1f).fillMaxWidth())
                Column(usable.toastsStandHere().editorWords(page).padding(bottom = 8.dp)) {
                    Row(
                        Modifier.fillMaxWidth().padding(top = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(Modifier.weight(1f), Alignment.Center) {
                            Transport(model, motion, Modifier.width(320.dp))
                        }
                        Tools(model, Modifier.width(320.dp))
                        Guidance(model, motion, onSheet, Modifier.weight(1f), Alignment.Start)
                    }
                    film()
                }
            }
            return@BoxWithConstraints
        }
        val controls: @Composable (Modifier) -> Unit = { modifier ->
            val scroll = rememberScrollState()
            Column(
                modifier
                    .then(usable)
                    .editorWords(page)
                    .fadingEnd(scroll)
                    .verticalScroll(scroll)
                    .padding(bottom = 8.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Transport(model, motion, Modifier.widthIn(max = 480.dp).fillMaxWidth())
                film()
                Tools(model, Modifier.widthIn(max = 480.dp).fillMaxWidth())
                Guidance(model, motion, onSheet, Modifier.fillMaxWidth())
            }
        }
        if (maxWidth > maxHeight && isShort) {
            Row(Modifier.fillMaxSize(), verticalAlignment = Alignment.CenterVertically) {
                picture(Modifier.toastsStandHere(inside = true).weight(1f).fillMaxHeight())
                controls(Modifier.weight(1f))
            }
        } else {
            val tallest = maxHeight * (1 - LEAST_PICTURE)
            Column(Modifier.fillMaxSize()) {
                picture(Modifier.weight(1f).fillMaxWidth())
                controls(Modifier.toastsStandHere().fillMaxWidth().heightIn(max = tallest))
            }
        }
    }
}

/** The end dissolves while there is more under it, so a cut-off line looks like one. */
private fun Modifier.fadingEnd(scroll: ScrollState): Modifier = graphicsLayer {
    compositingStrategy =
        if (scroll.canScrollForward) CompositingStrategy.Offscreen else CompositingStrategy.Auto
}
    .drawWithContent {
        drawContent()
        if (!scroll.canScrollForward) return@drawWithContent
        val fade = minOf(40.dp.toPx(), (scroll.maxValue - scroll.value).toFloat())
        drawRect(
            Brush.verticalGradient(
                listOf(Color.Black, Color.Transparent),
                size.height - fade,
                size.height,
            ),
            Offset(0f, size.height - fade),
            Size(size.width, fade),
            blendMode = BlendMode.DstIn,
        )
    }

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
private fun Picture(
    model: EditorModel,
    preview: RemotePreview?,
    poster: @Composable () -> Unit,
    page: AnimatedVisibilityScope?,
    pictureKey: String?,
    failed: String?,
    modifier: Modifier,
) {
    val isLeaving = page?.transition?.targetState == EnterExitState.PostExit
    val shape = Modifier.aspectRatio(preview?.aspect ?: (16f / 9f))
    Box(modifier) {
        Box(
            Modifier.fillMaxSize()
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    enabled = !model.previewUnavailable && !model.isSaving && failed == null,
                    onClick = model::togglePlay,
                )
                .clearAndSetSemantics { testTag = "editor-preview" },
            contentAlignment = Alignment.Center,
        ) {
            val still = preview?.still
            Box(Modifier.editorPicture(pictureKey, page).then(shape)) {
                // A surface is behind the window, so it would stay when the picture over it fades.
                preview
                    ?.player
                    ?.takeUnless { isLeaving && still != null }
                    ?.let { PlayerSurface(it, Modifier.fillMaxSize()) }
                if (still != null) {
                    EditorPicture(still)
                } else if (preview?.opening == null) {
                    poster()
                }
            }
        }
        AnimatedContent(
            failed ?: "".takeIf { model.previewUnavailable },
            Modifier.fillMaxSize().editorWords(page),
            transitionSpec = { fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade()) },
            contentAlignment = Alignment.Center,
            label = "trouble",
        ) { trouble ->
            if (trouble == null) return@AnimatedContent
            Box(Modifier.fillMaxSize(), Alignment.Center) {
                Box(shape) {
                    if (trouble.isEmpty())
                        StageMessage(stringResource(R.string.cap_playback_failed))
                    else
                        StageMessage(stringResource(R.string.editor_open_failed), trouble) {
                            CapButton(
                                stringResource(R.string.home_try_again),
                                { model.load() },
                                size = CapButtonSize.Medium,
                            )
                        }
                }
            }
        }
    }
}

@Composable
private fun Transport(model: EditorModel, motion: CutMotion, modifier: Modifier) {
    val steady = !model.isSaving && !model.isTrimming && model.phase == EditorModel.Phase.Ready
    val end = model.displayedTimeline.outputDuration
    val lengthLabel = stringResource(R.string.editor_length_label, CapFormat.timestamp(end))
    val haptics = rememberCapHaptics()
    Row(
        modifier.padding(horizontal = CapTheme.compactMargin, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Clock({ motion.hand.coerceIn(0.0, motion.length) }, Modifier.weight(1f))
        for (forward in listOf(false, true)) {
            if (forward) {
                CapIconButton(
                    if (model.isPlaying) CapIcons.Pause else CapIcons.Play,
                    stringResource(
                        if (model.isPlaying) R.string.player_pause else R.string.player_play
                    ),
                    model::togglePlay,
                    Modifier.size(56.dp).background(CapTheme.colors.quietFill, CircleShape),
                    enabled = steady && !model.previewUnavailable,
                )
            }
            val edge = model.edge(forward)
            CapIconButton(
                if (forward) CapIcons.StepForward else CapIcons.StepBack,
                stringResource(
                    when {
                        edge == 0.0 -> R.string.remote_edit_to_start
                        edge == end -> R.string.remote_edit_to_end
                        forward -> R.string.remote_edit_next
                        else -> R.string.remote_edit_previous
                    }
                ),
                {
                    haptics.detent()
                    edge?.let(model::seek)
                },
                enabled = steady && edge != null,
            )
        }
        Clock(
            motion::length,
            Modifier.weight(1f).clearAndSetSemantics { contentDescription = lengthLabel },
            CapTheme.colors.onCanvasSecondary,
            TextAlign.End,
        )
    }
}

@Composable
private fun Clock(
    time: () -> Double,
    modifier: Modifier,
    color: Color = CapTheme.colors.onCanvas,
    align: TextAlign = TextAlign.Start,
) {
    val current by rememberUpdatedState(time)
    val text by remember { derivedStateOf { CapFormat.timestamp(current()) } }
    Text(capTime(text), modifier, style = CapType.clock, color = color, textAlign = align)
}

private enum class Tool(
    @param:StringRes val label: Int,
    @param:StringRes val short: Int,
    @param:DrawableRes val icon: Int,
) {
    StartHere(R.string.remote_edit_start_here, R.string.remote_edit_start, CapIcons.CutStart),
    EndHere(R.string.remote_edit_end_here, R.string.remote_edit_end, CapIcons.CutEnd),
    Split(R.string.editor_split, R.string.editor_split, CapIcons.Split),
    Remove(R.string.remote_edit_remove, R.string.remote_edit_remove, CapIcons.Delete),
    PutBack(R.string.remote_edit_bring_back, R.string.remote_edit_bring_back, CapIcons.Undo),
    Done(R.string.action_done, R.string.action_done, CapIcons.Check);

    fun works(model: EditorModel): Boolean =
        !model.isSaving &&
            !model.isTrimming &&
            model.phase == EditorModel.Phase.Ready &&
            when (this) {
                StartHere -> model.canStartHere
                EndHere -> model.canEndHere
                Split -> model.canSplit
                Remove -> model.canRemove
                PutBack,
                Done -> true
            }

    fun use(model: EditorModel) {
        when (this) {
            StartHere -> model.startHere()
            EndHere -> model.endHere()
            Split -> model.split()
            Remove -> model.removeSelected()
            PutBack -> model.bringBack()
            Done -> model.select(null as Int?)
        }
    }
}

/**
 * What can be done where the hand is, or to the one thing that is picked out. Split keeps its place
 * between two that change.
 */
@Composable
private fun Tools(model: EditorModel, modifier: Modifier) {
    val (first, last) =
        when (model.selection) {
            is EditorModel.Selection.Part -> Tool.Remove to Tool.Done
            is EditorModel.Selection.Cut -> Tool.PutBack to Tool.Done
            null -> Tool.StartHere to Tool.EndHere
        }
    BoxWithConstraints(modifier.padding(horizontal = 12.dp)) {
        val width = with(LocalDensity.current) { (maxWidth / 3 - 8.dp).roundToPx() }
        val look = rememberToolLook(width)
        Row {
            ChangingTool(model, first, look, Modifier.weight(1f))
            Box(Modifier.weight(1f)) { ToolButton(model, Tool.Split, look, isGone = false) }
            ChangingTool(model, last, look, Modifier.weight(1f))
        }
    }
}

@Composable
private fun ChangingTool(model: EditorModel, tool: Tool, look: ToolLook, modifier: Modifier) {
    AnimatedContent(tool, modifier, transitionSpec = { swap() }, label = "tool") { shown ->
        ToolButton(model, shown, look, isGone = shown != tool)
    }
}

private class ToolLook(val isShort: Boolean, val style: TextStyle)

/** The largest form every tool fits in on one line, so that none looks different. */
@Composable
private fun rememberToolLook(width: Int): ToolLook {
    val measurer = rememberTextMeasurer()
    val looks =
        listOf(
            ToolLook(false, CapType.secondary),
            ToolLook(true, CapType.secondary),
            ToolLook(true, CapType.label),
        )
    val labels = Tool.entries.map { stringResource(it.label) to stringResource(it.short) }
    return remember(measurer, width, labels) {
        looks.firstOrNull { look ->
            labels.all { (full, short) ->
                val text = if (look.isShort) short else full
                measurer.measure(text, look.style, maxLines = 1).size.width <= width
            }
        } ?: looks.last()
    }
}

@Composable
private fun ToolButton(model: EditorModel, tool: Tool, look: ToolLook, isGone: Boolean) {
    // One on its way out keeps the look it had: what it could do is over, not switched off.
    val worked = remember { booleanArrayOf(tool.works(model)) }
    val works = if (isGone) worked[0] else tool.works(model).also { worked[0] = it }
    val colors = CapTheme.colors
    val ink = if (works) colors.onCanvas else colors.onCanvasSecondary.copy(alpha = 0.55f)
    val haptics = rememberCapHaptics()
    val label = stringResource(tool.label)
    Column(
        Modifier.fillMaxWidth()
            .heightIn(min = 60.dp)
            .clickable(enabled = works && !isGone, role = Role.Button) {
                if (tool != Tool.Done) haptics.confirm()
                tool.use(model)
            }
            .padding(horizontal = 4.dp, vertical = 6.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
    ) {
        Icon(painterResource(tool.icon), null, Modifier.size(24.dp), tint = ink)
        Text(
            stringResource(if (look.isShort) tool.short else tool.label),
            Modifier.semantics { contentDescription = label },
            style = look.style,
            color = ink,
            textAlign = TextAlign.Center,
            maxLines = 1,
        )
    }
}

private enum class Outcome {
    Facts,
    Restore,
    StartOver,
}

/** The next step, and under it what saving will do. Both keep their place whatever they say. */
@Composable
private fun Guidance(
    model: EditorModel,
    motion: CutMotion,
    onSheet: (EditorSheet) -> Unit,
    modifier: Modifier,
    side: Alignment.Horizontal = Alignment.CenterHorizontally,
) {
    val place = if (side == Alignment.Start) Alignment.CenterStart else Alignment.Center
    val align = if (side == Alignment.Start) TextAlign.Start else TextAlign.Center
    Column(modifier) {
        AnimatedContent(
            model.problem to model.nextStep,
            // Beside the tools it starts where the words in the button under it do.
            Modifier.fillMaxWidth()
                .padding(
                    horizontal = if (side == Alignment.Start) 12.dp else CapTheme.compactMargin
                ),
            transitionSpec = { swap() },
            contentAlignment = place,
            label = "next step",
        ) { (problem, step) ->
            Box(Modifier.fillMaxWidth().heightIn(min = 40.dp), place) {
                if (problem != null) ProblemLine(problem)
                else
                    Text(
                        stringResource(step.message),
                        style = CapType.secondary.copy(lineBreak = LineBreak.Heading),
                        color = CapTheme.colors.onCanvasSecondary,
                        textAlign = align,
                    )
            }
        }
        val choice =
            when {
                model.problem == EditorModel.Problem.Changed -> Outcome.StartOver
                model.hasChanges -> Outcome.Facts
                model.state.hasEdits -> Outcome.Restore
                else -> null
            }
        AnimatedContent(
            choice,
            Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
            transitionSpec = { swap() },
            contentAlignment = place,
            label = "outcome",
        ) { shown ->
            Box(Modifier.fillMaxWidth(), place) {
                if (shown == null) return@Box
                CapButton(
                    {
                        when (shown) {
                            Outcome.Facts -> onSheet(EditorSheet.Facts)
                            Outcome.Restore -> onSheet(EditorSheet.Restore)
                            Outcome.StartOver -> model.startOver()
                        }
                    },
                    style =
                        if (shown == Outcome.StartOver) CapButtonStyle.Quiet
                        else CapButtonStyle.Plain,
                    size = CapButtonSize.Medium,
                    enabled = !model.isSaving && shown == choice,
                ) {
                    when (shown) {
                        Outcome.Facts -> Summary(model, motion)
                        Outcome.Restore -> Text(stringResource(R.string.editor_restore))
                        Outcome.StartOver -> Text(stringResource(R.string.remote_edit_start_over))
                    }
                }
            }
        }
    }
}

/** One goes and the other comes in the same place, with hardly anything of the two at once. */
private fun AnimatedContentTransitionScope<*>.swap(): ContentTransform =
    fadeIn(tween(SWAP_IN, SWAP_IN / 3)) togetherWith
        fadeOut(tween(SWAP_OUT)) using
        SizeTransform(clip = false) { _, _ -> snap() }

/**
 * What saving does, in the largest form that takes one line. The length is on the clock too, so
 * where only one of the two fits it is what the comments lose. The mark is tied to the last word.
 * The sheet behind it says all of it.
 */
@Composable
private fun RowScope.Summary(model: EditorModel, motion: CutMotion) {
    val lost = lost(model)
    val fewer = lost?.let { fewer(model) }
    val whole = model.timeline.sourceDuration
    val shorter by
        remember(motion, whole) {
            derivedStateOf { CapFormat.length((whole - motion.length).coerceAtLeast(0.0)) }
        }
    val resources = LocalResources.current
    val outcome = lost ?: stringResource(R.string.remote_edit_same_link)
    val both = { length: String ->
        "${resources.getString(R.string.remote_edit_shorter, length)} · $outcome"
    }
    val final = CapFormat.length((whole - model.timeline.outputDuration).coerceAtLeast(0.0))
    val measurer = rememberTextMeasurer()
    val mark = Placeholder(1.4.em, 1.2.em, PlaceholderVerticalAlign.TextCenter)
    BoxWithConstraints(Modifier.weight(1f, fill = false)) {
        val styles =
            listOf(CapType.control, CapType.secondary, CapType.label).map { it.monospacedDigit() }
        val forms =
            styles.take(2).map { both to it } +
                listOfNotNull(lost, fewer).flatMap { words ->
                    styles.map { { _: String -> words } to it }
                }
        val (form, style) =
            forms.firstOrNull { (form, style) ->
                val text = marked(form(final))
                val range = AnnotatedString.Range(mark, text.length - 1, text.length)
                measurer
                    .measure(text, style, maxLines = 1, placeholders = listOf(range))
                    .size
                    .width <= constraints.maxWidth
            } ?: forms.last()
        Text(
            marked(form(shorter)),
            textAlign = TextAlign.Center,
            style = style.copy(lineBreak = LineBreak.Heading),
            inlineContent =
                mapOf(
                    MARK to
                        InlineTextContent(mark) {
                            Icon(
                                painterResource(CapIcons.Info),
                                null,
                                Modifier.fillMaxSize().padding(start = 4.dp),
                            )
                        }
                ),
        )
    }
}

private fun marked(text: String): AnnotatedString = buildAnnotatedString {
    append(text)
    append('\u00A0')
    appendInlineContent(MARK)
}

/** What comments and reactions lose, or null when every one keeps its place. */
@Composable
private fun lost(model: EditorModel): String? {
    val count = model.lostComments + model.lostReactions
    if (count == 0) return null
    val words =
        when (count) {
            model.lostComments -> R.plurals.remote_edit_lost_comments
            model.lostReactions -> R.plurals.remote_edit_lost_reactions
            else -> R.plurals.remote_edit_lost
        }
    return pluralStringResource(words, count, count)
}

/** The same in fewer words, for a narrow screen with large text. */
@Composable
private fun fewer(model: EditorModel): String {
    val count = model.lostComments + model.lostReactions
    return pluralStringResource(R.plurals.remote_edit_lost_short, count, count)
}

@Composable
private fun ProblemLine(problem: EditorModel.Problem) {
    Row(
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(
                if (problem == EditorModel.Problem.Offline) CapIcons.Offline else CapIcons.Warning
            ),
            null,
            Modifier.size(20.dp),
            tint = CapTheme.colors.warning,
        )
        Text(
            stringResource(problem.message),
            Modifier.weight(1f, fill = false),
            style = CapType.secondary.copy(lineBreak = LineBreak.Heading),
        )
    }
}

@Composable
private fun Facts(model: EditorModel, onRestore: () -> Unit, onDismiss: () -> Unit) {
    CapSheet(onDismiss, title = stringResource(R.string.remote_edit_facts)) {
        Fact(
            CapIcons.Link,
            stringResource(R.string.remote_edit_fact_link),
            stringResource(R.string.remote_edit_fact_link_body),
        )
        Fact(
            CapIcons.Clock,
            stringResource(R.string.remote_edit_fact_wait),
            stringResource(R.string.remote_edit_fact_wait_body),
        )
        Fact(
            CapIcons.Comment,
            lost(model) ?: stringResource(R.string.remote_edit_fact_comments),
            stringResource(R.string.remote_edit_fact_comments_body),
        )
        Fact(
            CapIcons.Transcript,
            stringResource(R.string.remote_edit_fact_words),
            stringResource(R.string.remote_edit_fact_words_body),
        )
        Fact(
            CapIcons.History,
            stringResource(R.string.remote_edit_fact_original),
            stringResource(R.string.remote_edit_fact_original_body),
        )
        if (model.state.hasEdits) {
            CapButton(
                stringResource(R.string.editor_restore),
                { close(onRestore) },
                Modifier.fillMaxWidth().padding(top = 8.dp),
                style = CapButtonStyle.Plain,
            )
        }
    }
}

@Composable
private fun ColumnScope.Fact(@DrawableRes icon: Int, title: String, body: String) {
    Row(
        Modifier.fillMaxWidth().padding(vertical = 10.dp).semantics(mergeDescendants = true) {},
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Icon(painterResource(icon), null, Modifier.size(24.dp), tint = CapTheme.colors.link)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, style = CapType.rowTitle)
            Text(body, style = CapType.secondary, color = CapTheme.colors.onCanvasSecondary)
        }
    }
}

private const val MARK = "info"

private const val SWAP_IN = 150
private const val SWAP_OUT = 90

/** Of the height, however large the text is. */
private const val LEAST_PICTURE = 0.3f
