package so.cap.mobile.features.edit

import android.view.HapticFeedbackConstants
import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import androidx.media3.ui.compose.SURFACE_TYPE_TEXTURE_VIEW
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.cap.StageNotice
import so.cap.mobile.features.cap.ViewerMessage

enum class EditorOutcome {
    Cancelled,
    Saved,
    Restored,
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun EditorScreen(
    model: EditorModel,
    preview: EditorPreview?,
    onFinished: (EditorOutcome) -> Unit,
) {
    LaunchedEffect(model) { model.load() }
    DisposableEffect(model) { onDispose { model.close() } }
    LaunchedEffect(model, model.outcome) { model.takeOutcome()?.let(onFinished) }
    var confirmingDiscard by rememberSaveable { mutableStateOf(false) }
    var confirmingRestore by rememberSaveable { mutableStateOf(false) }
    var restoring by rememberSaveable { mutableStateOf(false) }
    val cancel = {
        when (model.leaving()) {
            EditorModel.Leaving.Now -> onFinished(EditorOutcome.Cancelled)
            EditorModel.Leaving.AskFirst -> confirmingDiscard = true
            EditorModel.Leaving.NotYet -> Unit
        }
    }
    BackHandler(onBack = cancel)
    CapTheme(darkTheme = true) {
        var expanded by rememberSaveable { mutableStateOf(false) }
        BackHandler(enabled = expanded) { expanded = false }
        Column(Modifier.fillMaxSize().background(CapTheme.colors.viewer).safeDrawingPadding()) {
            if (!expanded) {
                BoxWithConstraints(Modifier.fillMaxWidth()) {
                    val compact = maxWidth < 360.dp * LocalDensity.current.fontScale
                    CapTopBar(
                        modifier = Modifier.heightIn(min = 68.dp),
                        title = if (compact) null else stringResource(R.string.remote_edit_title),
                        navigation = {
                            TextButton(onClick = cancel, enabled = !model.isSaving) {
                                Text(
                                    stringResource(R.string.action_cancel),
                                    color = CapTheme.colors.viewerFocus,
                                    style = CapType.control,
                                )
                            }
                        },
                        actions = {
                            if (!compact && model.phase is EditorModel.Phase.Ready)
                                HistoryTools(model)
                            val saveLabel = stringResource(R.string.editor_save)
                            if (model.phase is EditorModel.Phase.Ready) {
                                TextButton(
                                    onClick = {
                                        restoring = false
                                        model.save()
                                    },
                                    enabled =
                                        model.hasChanges &&
                                            !model.isSaving &&
                                            !model.isTrimming &&
                                            !model.isScrubbing,
                                    modifier =
                                        Modifier.heightIn(min = CapTheme.touchTarget).semantics {
                                            contentDescription = saveLabel
                                        },
                                    shape = RoundedCornerShape(12.dp),
                                    colors =
                                        ButtonDefaults.textButtonColors(
                                            containerColor = CapTheme.colors.action,
                                            contentColor = Color.White,
                                            disabledContainerColor = CapTheme.colors.selectedTray,
                                            disabledContentColor = Color.White.copy(alpha = 0.64f),
                                        ),
                                ) {
                                    if (model.isSaving) {
                                        CircularProgressIndicator(
                                            Modifier.size(20.dp),
                                            strokeWidth = 2.dp,
                                        )
                                    } else
                                        Text(
                                            saveLabel,
                                            style = CapType.control,
                                            modifier = Modifier.padding(horizontal = 8.dp),
                                        )
                                }
                            }
                        },
                    )
                }
            }
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                when (val phase = model.phase) {
                    EditorModel.Phase.Loading ->
                        ViewerMessage(
                            R.drawable.ic_schedule,
                            stringResource(R.string.remote_edit_loading),
                        ) {
                            CircularProgressIndicator(color = CapTheme.colors.viewerFocus)
                        }
                    is EditorModel.Phase.Failed ->
                        ViewerMessage(
                            icon = R.drawable.ic_warning,
                            title = stringResource(R.string.editor_open_failed),
                            description = phase.message,
                        ) {
                            CapPrimaryButton(onClick = { model.load() }) {
                                Text(stringResource(R.string.home_try_again))
                            }
                        }
                    EditorModel.Phase.Ready ->
                        EditorContent(
                            model,
                            preview,
                            expanded,
                            onExpand = { expanded = !expanded },
                            onRestore = { confirmingRestore = true },
                        )
                }
            }
        }
        if (confirmingDiscard) {
            AlertDialog(
                onDismissRequest = { confirmingDiscard = false },
                containerColor = CapTheme.colors.tray,
                title = {
                    Text(
                        stringResource(R.string.editor_discard_title),
                        style = CapType.panelHeading,
                        color = Color.White,
                    )
                },
                confirmButton = {
                    TextButton(
                        onClick = {
                            confirmingDiscard = false
                            onFinished(EditorOutcome.Cancelled)
                        }
                    ) {
                        Text(
                            stringResource(R.string.editor_discard),
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                },
                dismissButton = {
                    TextButton(onClick = { confirmingDiscard = false }) {
                        Text(stringResource(R.string.editor_keep_editing))
                    }
                },
            )
        }
        if (confirmingRestore) {
            AlertDialog(
                onDismissRequest = { confirmingRestore = false },
                containerColor = CapTheme.colors.tray,
                title = {
                    Text(
                        stringResource(R.string.editor_restore_title),
                        style = CapType.panelHeading,
                        color = Color.White,
                    )
                },
                text = { Text(stringResource(R.string.editor_restore_message)) },
                confirmButton = {
                    TextButton(
                        onClick = {
                            confirmingRestore = false
                            restoring = true
                            model.restoreOriginal()
                        }
                    ) {
                        Text(
                            stringResource(R.string.editor_restore),
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                },
                dismissButton = {
                    TextButton(onClick = { confirmingRestore = false }) {
                        Text(stringResource(R.string.action_cancel))
                    }
                },
            )
        }
        model.errorMessage?.let { message ->
            AlertDialog(
                onDismissRequest = { model.errorMessage = null },
                containerColor = CapTheme.colors.tray,
                title = {
                    Text(
                        stringResource(R.string.editor_save_failed),
                        style = CapType.panelHeading,
                        color = Color.White,
                    )
                },
                text = { Text(message, style = CapType.bodyText) },
                confirmButton = {
                    TextButton(
                        onClick = {
                            model.errorMessage = null
                            if (restoring) confirmingRestore = true else model.save()
                        }
                    ) {
                        Text(stringResource(R.string.home_try_again))
                    }
                },
                dismissButton = {
                    TextButton(onClick = { model.errorMessage = null }) {
                        Text(stringResource(R.string.editor_keep_editing))
                    }
                },
            )
        }
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
private fun EditorContent(
    model: EditorModel,
    preview: EditorPreview?,
    expanded: Boolean,
    onExpand: () -> Unit,
    onRestore: () -> Unit,
) {
    val view = LocalView.current
    val clips = model.timeline.clips.size
    var shownClips by remember { mutableIntStateOf(clips) }
    LaunchedEffect(clips) {
        if (clips != shownClips) view.performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK)
        shownClips = clips
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val compact = maxWidth < 360.dp * LocalDensity.current.fontScale
        val short = !expanded && maxWidth > maxHeight && maxHeight < 440.dp
        val controlsHeight = maxHeight * 0.75f
        val controls: @Composable (Modifier) -> Unit = { modifier ->
            Column(modifier.verticalScroll(rememberScrollState())) {
                if (!expanded && compact) {
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = 12.dp),
                        horizontalArrangement = Arrangement.End,
                    ) {
                        HistoryTools(model)
                    }
                }
                Transport(model, expanded, onExpand)
                if (!expanded) {
                    Column(
                        Modifier.align(Alignment.CenterHorizontally)
                            .widthIn(max = 440.dp)
                            .fillMaxWidth()
                    ) {
                        EditorTimeline(
                            model,
                            preview?.filmstrip,
                            preview?.videoAspect ?: (9f / 16f),
                            Modifier.padding(horizontal = CapTheme.compactMargin),
                            enabled = !model.isSaving,
                        )
                        ClipTools(model, onRestore)
                    }
                }
            }
        }
        if (short) {
            Row(Modifier.fillMaxSize(), verticalAlignment = Alignment.CenterVertically) {
                EditPreview(model, preview, Modifier.weight(1f).fillMaxHeight())
                controls(Modifier.weight(1f))
            }
        } else {
            Column(Modifier.fillMaxSize()) {
                EditPreview(model, preview, Modifier.weight(1f).fillMaxWidth())
                controls(Modifier.fillMaxWidth().heightIn(max = controlsHeight))
            }
        }
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
private fun EditPreview(model: EditorModel, preview: EditorPreview?, modifier: Modifier) {
    Box(modifier, contentAlignment = Alignment.Center) {
        if (preview != null) {
            Box(
                Modifier.fillMaxSize().clearAndSetSemantics { testTag = "editor-preview" },
                contentAlignment = Alignment.Center,
            ) {
                PlayerSurface(
                    player = preview.player,
                    modifier = Modifier.aspectRatio(preview.videoAspect),
                )
                if (model.showsSource) {
                    PlayerSurface(
                        player = preview.sourcePlayer,
                        modifier = Modifier.aspectRatio(preview.videoAspect),
                        surfaceType = SURFACE_TYPE_TEXTURE_VIEW,
                    )
                }
            }
        }
        if (model.previewUnavailable) {
            StageNotice(R.drawable.ic_play_disabled, stringResource(R.string.cap_playback_failed))
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Transport(model: EditorModel, expanded: Boolean, onExpand: () -> Unit) {
    val length = CapFormat.timestamp(model.displayedTimeline.outputDuration)
    val lengthLabel = stringResource(R.string.editor_length_label, length)
    Row(
        Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        CapIconButton(
            if (model.isPlaying) R.drawable.ic_cap_pause else R.drawable.ic_cap_play,
            stringResource(if (model.isPlaying) R.string.player_pause else R.string.player_play),
            onClick = model::togglePlay,
            enabled = !model.previewUnavailable && !model.isSaving && !model.isTrimming,
            modifier = Modifier.clip(CircleShape).background(Color.White),
            tint = CapTheme.colors.viewer,
        )
        FlowRow(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                CapFormat.timestamp(model.outputTime),
                style = CapType.mediaTime,
                color = Color.White,
                modifier = Modifier.align(Alignment.CenterVertically),
            )
            Text(
                "/ $length",
                color = Color.White.copy(alpha = 0.76f),
                style = CapType.bodyText.monospacedDigit(),
                modifier =
                    Modifier.align(Alignment.CenterVertically).clearAndSetSemantics {
                        contentDescription = lengthLabel
                    },
            )
        }
        CapIconButton(
            if (expanded) R.drawable.ic_close else R.drawable.ic_fullscreen,
            stringResource(
                if (expanded) R.string.player_close_fullscreen else R.string.player_fullscreen
            ),
            onClick = onExpand,
            enabled = expanded || !model.previewUnavailable,
            tint = Color.White,
        )
    }
}

@Composable
private fun HistoryTools(model: EditorModel) {
    val enabled = !model.isSaving && !model.isTrimming && !model.isScrubbing
    CapIconButton(
        R.drawable.ic_undo,
        stringResource(R.string.editor_undo),
        model::undo,
        enabled = enabled && model.canUndo,
        tint = Color.White,
    )
    CapIconButton(
        R.drawable.ic_redo,
        stringResource(R.string.editor_redo),
        model::redo,
        enabled = enabled && model.canRedo,
        tint = Color.White,
    )
}

@Composable
private fun ClipTools(model: EditorModel, onRestore: () -> Unit) {
    val enabled = !model.isSaving && !model.isScrubbing && !model.isTrimming
    Row(Modifier.fillMaxWidth().background(CapTheme.colors.tray).padding(vertical = 6.dp)) {
        ToolButton(
            R.string.editor_split,
            R.drawable.ic_content_cut,
            enabled && model.canSplit,
            model::split,
        )
        ToolButton(
            R.string.editor_delete,
            R.drawable.ic_delete,
            enabled && model.canDelete,
            model::deleteSelected,
        )
        if (model.state.hasEdits) {
            ToolButton(R.string.editor_restore, R.drawable.ic_history, enabled, onRestore)
        }
    }
}

@Composable
private fun RowScope.ToolButton(
    @StringRes label: Int,
    @DrawableRes icon: Int,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val description = stringResource(label)
    Column(
        Modifier.weight(1f)
            .heightIn(min = 64.dp)
            .alpha(if (enabled) 1f else 0.45f)
            .clip(RoundedCornerShape(12.dp))
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = description }
            .padding(horizontal = 4.dp, vertical = 6.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterVertically),
    ) {
        Icon(painterResource(icon), null, tint = Color.White, modifier = Modifier.size(22.dp))
        Text(
            description,
            style = CapType.secondary,
            color = Color.White,
            textAlign = TextAlign.Center,
            modifier = Modifier.clearAndSetSemantics {},
        )
    }
}
