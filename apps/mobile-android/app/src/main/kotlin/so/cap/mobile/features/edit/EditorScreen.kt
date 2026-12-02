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
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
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
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.features.cap.StageNotice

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
    val cancel = {
        when (model.leaving()) {
            EditorModel.Leaving.Now -> onFinished(EditorOutcome.Cancelled)
            EditorModel.Leaving.AskFirst -> confirmingDiscard = true
            EditorModel.Leaving.NotYet -> Unit
        }
    }
    BackHandler(onBack = cancel)
    CapTheme(darkTheme = true) {
        Column(Modifier.fillMaxSize().background(Color.Black).safeDrawingPadding()) {
            TopAppBar(
                title = { Text(stringResource(R.string.editor_title)) },
                navigationIcon = {
                    TextButton(onClick = cancel, enabled = !model.isSaving) {
                        Text(stringResource(R.string.action_cancel))
                    }
                },
                actions = {
                    val saveLabel = stringResource(R.string.editor_save)
                    TextButton(
                        onClick = { model.save() },
                        enabled = model.hasChanges && !model.isSaving,
                        modifier = Modifier.semantics { contentDescription = saveLabel },
                    ) {
                        if (model.isSaving) {
                            CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                        } else {
                            Text(saveLabel)
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = Color.Black),
            )
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                when (val phase = model.phase) {
                    EditorModel.Phase.Loading -> CircularProgressIndicator(color = Color.White)
                    is EditorModel.Phase.Failed ->
                        EmptyState(
                            icon = R.drawable.ic_warning,
                            title = stringResource(R.string.editor_open_failed),
                            description = phase.message,
                            actions = {
                                InkButton(onClick = { model.load() }) {
                                    Text(stringResource(R.string.home_try_again))
                                }
                            },
                        )
                    EditorModel.Phase.Ready ->
                        EditorContent(model, preview, onRestore = { confirmingRestore = true })
                }
            }
        }
        if (confirmingDiscard) {
            AlertDialog(
                onDismissRequest = { confirmingDiscard = false },
                title = { Text(stringResource(R.string.editor_discard_title)) },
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
                title = { Text(stringResource(R.string.editor_restore_title)) },
                text = { Text(stringResource(R.string.editor_restore_message)) },
                confirmButton = {
                    TextButton(
                        onClick = {
                            confirmingRestore = false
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
                title = { Text(stringResource(R.string.editor_save_failed)) },
                text = { Text(message) },
                confirmButton = {
                    TextButton(onClick = { model.errorMessage = null }) {
                        Text(stringResource(R.string.action_ok))
                    }
                },
            )
        }
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
private fun EditorContent(model: EditorModel, preview: EditorPreview?, onRestore: () -> Unit) {
    val view = LocalView.current
    val clips = model.timeline.clips.size
    var shownClips by remember { mutableIntStateOf(clips) }
    LaunchedEffect(clips) {
        if (clips != shownClips) view.performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK)
        shownClips = clips
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = maxWidth >= 600.dp && maxHeight >= 600.dp
        Column(
            modifier = Modifier.fillMaxSize().padding(bottom = 8.dp),
            verticalArrangement = Arrangement.spacedBy(18.dp),
        ) {
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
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
                    StageNotice(
                        R.drawable.ic_play_disabled,
                        stringResource(R.string.cap_playback_failed),
                    )
                }
            }
            val length = CapFormat.timestamp(model.displayedTimeline.outputDuration)
            val label = stringResource(R.string.editor_length_label, length)
            Text(
                text = "${CapFormat.timestamp(model.outputTime)} / $length",
                style = CapType.subheadline.copy(fontFeatureSettings = "tnum"),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.End,
                modifier =
                    Modifier.fillMaxWidth()
                        .padding(horizontal = CapTheme.spacing)
                        .alpha(if (model.isTrimming) 0f else 1f)
                        .semantics { contentDescription = label },
            )
            if (wide) {
                Row(
                    Modifier.padding(horizontal = CapTheme.spacing),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    HistoryTools(model)
                    EditorTimeline(
                        model,
                        preview?.filmstrip,
                        preview?.videoAspect ?: (9f / 16f),
                        Modifier.weight(1f).padding(horizontal = 6.dp),
                    )
                    ClipTools(model, onRestore)
                }
            } else {
                EditorTimeline(
                    model,
                    preview?.filmstrip,
                    preview?.videoAspect ?: (9f / 16f),
                    Modifier.padding(horizontal = 15.dp),
                )
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = CapTheme.spacing),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    HistoryTools(model)
                    Spacer(Modifier.weight(1f))
                    ClipTools(model, onRestore)
                }
            }
        }
    }
}

@Composable
private fun HistoryTools(model: EditorModel) {
    ToolButton(R.string.editor_undo, R.drawable.ic_undo, model.canUndo, model::undo)
    ToolButton(R.string.editor_redo, R.drawable.ic_redo, model.canRedo, model::redo)
}

@Composable
private fun ClipTools(model: EditorModel, onRestore: () -> Unit) {
    if (model.state.hasEdits) {
        ToolButton(R.string.editor_restore, R.drawable.ic_history, !model.isSaving, onRestore)
    }
    ToolButton(R.string.editor_split, R.drawable.ic_content_cut, model.canSplit, model::split)
    ToolButton(R.string.editor_delete, R.drawable.ic_delete, model.canDelete, model::deleteSelected)
}

@Composable
private fun ToolButton(
    @StringRes label: Int,
    @DrawableRes icon: Int,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val description = stringResource(label)
    Box(
        modifier =
            Modifier.size(48.dp)
                .alpha(if (enabled) 1f else 0.35f)
                .clip(CircleShape)
                .background(Color.White.copy(alpha = 0.14f))
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            tint = Color.White,
            modifier = Modifier.size(22.dp),
        )
    }
}
