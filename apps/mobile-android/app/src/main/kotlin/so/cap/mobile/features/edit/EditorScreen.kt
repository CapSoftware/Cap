package so.cap.mobile.features.edit

import android.animation.ValueAnimator
import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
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
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.capTime
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.designsystem.thumbnailBucket
import so.cap.mobile.features.cap.ProblemFrame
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
 * before the picture when the screen closes.
 */
@Composable
fun EditorScreen(
    model: EditorModel,
    preview: RemotePreview?,
    onFinished: (EditorOutcome) -> Unit,
    poster: @Composable () -> Unit = {},
    page: AnimatedVisibilityScope? = null,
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
            when (val phase = model.phase) {
                is EditorModel.Phase.Failed -> OpenFailed(phase.message) { model.load() }
                else -> Editor(model, preview, poster, page, onSheet = { sheet = it })
            }
        }
        when (sheet) {
            EditorSheet.Discard ->
                Choice(
                    title = stringResource(R.string.editor_discard_title),
                    act = stringResource(R.string.editor_discard),
                    keep = stringResource(R.string.editor_keep_editing),
                    onAct = { onFinished(EditorOutcome.Cancelled) },
                    onDismiss = { sheet = null },
                )
            EditorSheet.Restore ->
                Choice(
                    title = stringResource(R.string.editor_restore_title),
                    message = stringResource(R.string.editor_restore_message),
                    act = stringResource(R.string.editor_restore),
                    keep = stringResource(R.string.action_cancel),
                    onAct = { model.restoreOriginal() },
                    onDismiss = { sheet = null },
                    style = CapButtonStyle.Primary,
                )
            EditorSheet.Facts -> Facts(model, { sheet = EditorSheet.Restore }, { sheet = null })
            null -> Unit
        }
    }
}

/** The shape of the viewer's own problem page, so the two read as one. */
@Composable
private fun OpenFailed(message: String, onRetry: () -> Unit) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Box(Modifier.widthIn(max = 480.dp).aspectRatio(16f / 9f)) {
            ProblemFrame(CapIcons.Warning, missing = false)
        }
        Column(
            Modifier.widthIn(max = 480.dp)
                .padding(horizontal = CapTheme.compactMargin, vertical = 24.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                stringResource(R.string.editor_open_failed),
                Modifier.semantics { heading() },
                color = CapTheme.colors.onCanvas,
                style = CapType.panelHeading,
            )
            Text(message, color = CapTheme.colors.onCanvasSecondary, style = CapType.bodyText)
            CapButton(
                stringResource(R.string.home_try_again),
                onRetry,
                Modifier.padding(top = 14.dp).fillMaxWidth(),
            )
        }
    }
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
    onSheet: (EditorSheet) -> Unit,
) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val sideways = maxWidth > maxHeight && maxHeight < 440.dp
        val isLeaving = page?.transition?.targetState == EnterExitState.PostExit
        val tallest = maxHeight * 0.82f
        val controls: @Composable (Modifier) -> Unit = { modifier ->
            Column(
                modifier
                    .editorWords(page)
                    .verticalScroll(rememberScrollState())
                    .padding(bottom = 8.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Transport(model)
                CutTimeline(
                    model,
                    preview?.film,
                    preview?.sound,
                    preview?.opening,
                    preview?.aspect ?: (16f / 9f),
                    enabled = !model.isSaving && model.phase == EditorModel.Phase.Ready,
                    reducedMotion = remember { !ValueAnimator.areAnimatorsEnabled() },
                )
                Tools(model)
                Guidance(model, onSheet)
            }
        }
        if (sideways) {
            Row(Modifier.fillMaxSize(), verticalAlignment = Alignment.CenterVertically) {
                Picture(model, preview, poster, isLeaving, Modifier.weight(1f).fillMaxHeight())
                controls(Modifier.weight(1f))
            }
        } else {
            Column(Modifier.fillMaxSize()) {
                Picture(model, preview, poster, isLeaving, Modifier.weight(1f).fillMaxWidth())
                controls(Modifier.fillMaxWidth().heightIn(max = tallest))
            }
        }
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
private fun Picture(
    model: EditorModel,
    preview: RemotePreview?,
    poster: @Composable () -> Unit,
    isLeaving: Boolean,
    modifier: Modifier,
) {
    Box(
        modifier
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                enabled = !model.previewUnavailable && !model.isSaving,
                onClick = model::togglePlay,
            )
            .clearAndSetSemantics { testTag = "editor-preview" },
        contentAlignment = Alignment.Center,
    ) {
        val still = preview?.still
        Box(Modifier.aspectRatio(preview?.aspect ?: (16f / 9f))) {
            // A surface is behind the window, so it would stay when the picture over it fades.
            preview
                ?.player
                ?.takeUnless { isLeaving && still != null }
                ?.let { PlayerSurface(it, Modifier.fillMaxSize()) }
            if (still != null) {
                Image(still, null, Modifier.fillMaxSize(), contentScale = ContentScale.FillBounds)
            } else if (preview?.opening == null) {
                poster()
            }
        }
    }
    if (model.previewUnavailable) {
        Box(modifier, contentAlignment = Alignment.Center) {
            StageMessage(stringResource(R.string.cap_playback_failed))
        }
    }
}

@Composable
private fun Transport(model: EditorModel) {
    val steady = !model.isSaving && !model.isTrimming && model.phase == EditorModel.Phase.Ready
    val end = model.displayedTimeline.outputDuration
    val lengthLabel = stringResource(R.string.editor_length_label, CapFormat.timestamp(end))
    val haptics = rememberCapHaptics()
    Row(
        Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            capTime(CapFormat.timestamp(model.outputTime.coerceIn(0.0, end))),
            Modifier.weight(1f),
            style = CapType.clock,
        )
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
            CapIconButton(
                if (forward) CapIcons.ChevronRight else CapIcons.ChevronLeft,
                stringResource(
                    if (forward) R.string.remote_edit_next else R.string.remote_edit_previous
                ),
                {
                    haptics.detent()
                    model.edge(forward)?.let(model::seek)
                },
                enabled = steady && model.edge(forward) != null,
            )
        }
        Text(
            capTime(CapFormat.timestamp(end)),
            Modifier.weight(1f).clearAndSetSemantics { contentDescription = lengthLabel },
            style = CapType.clock,
            color = CapTheme.colors.onCanvasSecondary,
            textAlign = TextAlign.End,
        )
    }
}

private enum class ToolSet {
    Playhead,
    Part,
    Cut,
}

/** What can be done where the hand is, or to the one thing that is picked out. */
@Composable
private fun Tools(model: EditorModel) {
    val steady = !model.isSaving && !model.isTrimming && model.phase == EditorModel.Phase.Ready
    val tools =
        when (model.selection) {
            is EditorModel.Selection.Part -> ToolSet.Part
            is EditorModel.Selection.Cut -> ToolSet.Cut
            null -> ToolSet.Playhead
        }
    val haptics = rememberCapHaptics()
    fun acting(act: () -> Unit) = {
        haptics.confirm()
        act()
    }
    AnimatedContent(
        tools,
        Modifier.widthIn(max = 480.dp).fillMaxWidth(),
        transitionSpec = { takeTurns() },
        label = "tools",
    ) { shown ->
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.Center,
        ) {
            when (shown) {
                ToolSet.Playhead -> {
                    Tool(
                        stringResource(R.string.remote_edit_start_here),
                        CapIcons.CutStart,
                        steady && model.canStartHere,
                        acting(model::startHere),
                    )
                    Tool(
                        stringResource(R.string.editor_split),
                        CapIcons.Split,
                        steady && model.canSplit,
                        acting(model::split),
                    )
                    Tool(
                        stringResource(R.string.remote_edit_end_here),
                        CapIcons.CutEnd,
                        steady && model.canEndHere,
                        acting(model::endHere),
                    )
                }
                ToolSet.Part -> {
                    Tool(
                        stringResource(R.string.remote_edit_remove),
                        CapIcons.Delete,
                        steady && model.canRemove,
                        acting(model::removeSelected),
                    )
                    Tool(
                        stringResource(R.string.editor_split),
                        CapIcons.Split,
                        steady && model.canSplit,
                        acting(model::split),
                    )
                    Tool(
                        stringResource(R.string.action_done),
                        CapIcons.Check,
                        steady,
                    ) {
                        model.select(null as Int?)
                    }
                }
                ToolSet.Cut -> {
                    Tool(
                        stringResource(R.string.remote_edit_bring_back),
                        CapIcons.Undo,
                        steady,
                        acting(model::bringBack),
                    )
                    Tool(stringResource(R.string.action_done), CapIcons.Check, steady) {
                        model.select(null as Int?)
                    }
                }
            }
        }
    }
}

@Composable
private fun RowScope.Tool(
    label: String,
    @DrawableRes icon: Int,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val colors = CapTheme.colors
    val ink = if (enabled) colors.onCanvas else colors.onCanvasSecondary.copy(alpha = 0.55f)
    Column(
        Modifier.weight(1f)
            .widthIn(max = 160.dp)
            .heightIn(min = 60.dp)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 4.dp, vertical = 6.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
    ) {
        Icon(painterResource(icon), null, Modifier.size(24.dp), tint = ink)
        Text(label, style = CapType.secondary, color = ink, textAlign = TextAlign.Center)
    }
}

/** The next step, and under it what saving will do. Both keep their place whatever they say. */
@Composable
private fun Guidance(model: EditorModel, onSheet: (EditorSheet) -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        AnimatedContent(
            model.problem to model.nextStep,
            Modifier.fillMaxWidth(),
            transitionSpec = { takeTurns() },
            contentAlignment = Alignment.Center,
            label = "next step",
        ) { (problem, step) ->
            Box(Modifier.fillMaxWidth().heightIn(min = 40.dp), Alignment.Center) {
                if (problem != null) ProblemLine(model, problem)
                else
                    Text(
                        stringResource(step.message),
                        style = CapType.secondary,
                        color = CapTheme.colors.onCanvasSecondary,
                        textAlign = TextAlign.Center,
                    )
            }
        }
        Box(Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget), Alignment.Center) {
            if (model.hasChanges) {
                CapButton(
                    { onSheet(EditorSheet.Facts) },
                    style = CapButtonStyle.Plain,
                    size = CapButtonSize.Medium,
                    enabled = !model.isSaving,
                ) {
                    Text(
                        summary(model),
                        Modifier.weight(1f, fill = false),
                        textAlign = TextAlign.Center,
                    )
                    Icon(painterResource(CapIcons.Info), null, Modifier.size(18.dp))
                }
            } else if (model.state.hasEdits) {
                CapButton(
                    stringResource(R.string.editor_restore),
                    { onSheet(EditorSheet.Restore) },
                    style = CapButtonStyle.Plain,
                    size = CapButtonSize.Medium,
                    enabled = !model.isSaving,
                )
            }
        }
    }
}

/** One line is gone before the next is there, so two are never printed over each other. */
private fun AnimatedContentTransitionScope<*>.takeTurns(): ContentTransform =
    fadeIn(tween(TURN_MILLIS, TURN_MILLIS)) togetherWith
        fadeOut(tween(TURN_MILLIS)) using
        SizeTransform(clip = false) { _, _ -> snap() }

@Composable
private fun summary(model: EditorModel): String {
    val timeline = model.displayedTimeline
    val shorter =
        stringResource(
            R.string.remote_edit_shorter,
            CapFormat.length(timeline.sourceDuration - timeline.outputDuration),
        )
    return "$shorter · ${lost(model) ?: stringResource(R.string.remote_edit_same_link)}"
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

@Composable
private fun ProblemLine(model: EditorModel, problem: EditorModel.Problem) {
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
            style = CapType.secondary,
        )
        if (problem == EditorModel.Problem.Changed) {
            CapButton(
                stringResource(R.string.remote_edit_start_over),
                { model.startOver() },
                style = CapButtonStyle.Quiet,
                size = CapButtonSize.Medium,
            )
        }
    }
}

@Composable
private fun Choice(
    title: String,
    act: String,
    keep: String,
    onAct: () -> Unit,
    onDismiss: () -> Unit,
    message: String? = null,
    style: CapButtonStyle = CapButtonStyle.Destructive,
) {
    CapSheet(onDismiss, title = title, closeLabel = null) {
        if (message != null) {
            Text(message, style = CapType.bodyText, color = CapTheme.colors.onCanvasSecondary)
        }
        CapButton(
            act,
            { close(onAct) },
            Modifier.fillMaxWidth().padding(top = 16.dp),
            style = style,
        )
        CapButton(
            keep,
            { close() },
            Modifier.fillMaxWidth().padding(top = 4.dp),
            style = CapButtonStyle.Plain,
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

private const val TURN_MILLIS = 90
