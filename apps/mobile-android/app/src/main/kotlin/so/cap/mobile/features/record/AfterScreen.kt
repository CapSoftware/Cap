package so.cap.mobile.features.record

import android.content.Intent
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType

@Composable
fun AfterScreen(
    coordinator: RecordingCoordinator,
    onClose: () -> Unit,
    onOpenCap: (String) -> Unit,
    onRecordAnother: () -> Unit,
    onDiscardFailedRecording: (jobId: String) -> Unit,
) {
    val item = coordinator.afterItem()
    BackHandler(enabled = item != null, onBack = onClose)
    Surface(modifier = Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        if (item != null) {
            key(item.jobId) {
                Content(
                    item,
                    coordinator,
                    onClose,
                    onOpenCap,
                    onRecordAnother,
                    onDiscardFailedRecording,
                )
            }
        }
    }
}

@Composable
private fun Content(
    item: RecentRecording,
    coordinator: RecordingCoordinator,
    onClose: () -> Unit,
    onOpenCap: (String) -> Unit,
    onRecordAnother: () -> Unit,
    onDiscardFailedRecording: (jobId: String) -> Unit,
) {
    val colors = CapTheme.colors
    val failed = item.status is RecentStatus.Failed
    val openable = item.capId != null && !failed
    var renaming by rememberSaveable { mutableStateOf(false) }
    val cap =
        item.capId?.let { id ->
            coordinator.session?.let { session ->
                session.currentLibraryKey?.let {
                    session.library(it).caps.firstOrNull { cap -> cap.id == id }
                }
            }
        }
    Column(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        CapTopBar(
            navigation = {
                CapIconButton(
                    CapIcons.Close,
                    stringResource(R.string.after_close),
                    onClose,
                    modifier = Modifier.testTag("afterClose"),
                )
            },
            actions = {
                if (openable) {
                    val rename = stringResource(R.string.after_rename)
                    TextButton(
                        onClick = { renaming = true },
                        modifier =
                            Modifier.testTag("afterRename").semantics {
                                contentDescription = rename
                            },
                    ) {
                        Text(rename, style = CapType.control)
                    }
                }
            },
        )
        BoxWithConstraints(
            Modifier.widthIn(max = 560.dp)
                .fillMaxSize()
                .padding(horizontal = CapTheme.compactMargin)
        ) {
            val area = maxHeight
            Column(
                Modifier.fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .heightIn(min = area)
                    .padding(vertical = 12.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(
                    Modifier.fillMaxWidth(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    RecordingSummary(item, cap)
                    Spacer(Modifier.height(12.dp))
                }
                Column(
                    Modifier.fillMaxWidth(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    if (failed) {
                        CapPrimaryButton(
                            text = stringResource(R.string.after_try_again),
                            onClick = coordinator::retryAfter,
                            enabled = item.durationSeconds != null,
                            modifier = Modifier.fillMaxWidth().testTag("afterRetry"),
                        )
                        Spacer(Modifier.height(8.dp))
                        CapSecondaryButton(
                            text = stringResource(R.string.record_keep),
                            onClick = onClose,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        DiscardFailedRecording(item, onDiscardFailedRecording)
                    } else {
                        CapPrimaryButton(
                            text =
                                stringResource(
                                    if (item.linkCopied) R.string.after_copy_again
                                    else R.string.upload_copy_link
                                ),
                            onClick = { coordinator.copyLink(item) },
                            enabled = item.shareUrl != null,
                            modifier = Modifier.fillMaxWidth().testTag("afterCopy"),
                        )
                    }
                    RecordingActions(item, onOpenCap, onRecordAnother)
                }
            }
        }
    }
    if (renaming && openable) {
        RenameDialog(
            initialTitle = cap?.title ?: item.title.orEmpty(),
            onDismiss = { renaming = false },
            onSave = {
                coordinator.renameAfter(it)
                renaming = false
            },
        )
    }
}

@Composable
private fun RecordingSummary(item: RecentRecording, cap: CapSummary?) {
    val colors = CapTheme.colors
    val status = item.status
    val icon =
        when (status) {
            is RecentStatus.Uploading -> CapIcons.Upload
            RecentStatus.Ready -> CapIcons.Check
            is RecentStatus.Failed -> CapIcons.Warning
        }
    val statusIcon: @Composable () -> Unit = {
        Box(
            Modifier.size(72.dp).clip(RoundedCornerShape(16.dp)).background(colors.panel),
            contentAlignment = Alignment.Center,
        ) {
            Icon(painterResource(icon), null, Modifier.size(30.dp), tint = colors.link)
        }
    }
    if (cap?.thumbnailUrl != null) {
        RecordingThumbnail(
            cap,
            248.dp,
            Modifier.size(162.dp, 248.dp).clip(RoundedCornerShape(16.dp)),
            statusIcon,
        )
    } else {
        statusIcon()
    }
    Text(
        stringResource(
            when (status) {
                is RecentStatus.Uploading -> R.string.after_uploading
                RecentStatus.Ready -> R.string.after_ready
                is RecentStatus.Failed -> R.string.after_failed
            }
        ),
        style = CapType.section,
        color = colors.onCanvas,
        textAlign = TextAlign.Center,
        modifier = Modifier.semantics { heading() },
    )
    if (status is RecentStatus.Failed) {
        Text(
            recordingLabel(item),
            style = CapType.control,
            color = colors.onCanvas,
            textAlign = TextAlign.Center,
        )
    } else {
        (cap?.title ?: item.title)?.let {
            Text(it, style = CapType.control, color = colors.onCanvas, textAlign = TextAlign.Center)
        }
        item.durationSeconds?.let {
            Text(
                formatDuration(it),
                style = CapType.mediaTime,
                color = colors.onCanvas,
                modifier = Modifier.testTag("afterDuration"),
            )
        }
    }
    val message =
        when (status) {
            is RecentStatus.Uploading ->
                stringResource(
                    when {
                        item.shareUrl == null -> R.string.after_uploading_waiting
                        item.linkCopied -> R.string.after_uploading_copy
                        else -> R.string.after_uploading_link
                    }
                )
            RecentStatus.Ready -> stringResource(R.string.after_ready_copy)
            is RecentStatus.Failed -> status.message
        }
    Text(
        message,
        style = CapType.bodyText,
        color = colors.onCanvasSecondary,
        textAlign = TextAlign.Center,
    )
    if (status is RecentStatus.Uploading) {
        val progress = status.fraction.toFloat().coerceIn(0f, 1f)
        LinearProgressIndicator(
            progress = { progress },
            modifier = Modifier.fillMaxWidth(),
            color = colors.action,
            trackColor = colors.panel,
        )
        Text(
            stringResource(R.string.record_percent_uploaded, (progress * 100).roundToInt()),
            style = CapType.secondary,
            color = colors.onCanvasSecondary,
            modifier = Modifier.testTag("afterProgress"),
        )
    }
    if (status is RecentStatus.Failed) {
        Text(
            stringResource(
                if (item.durationSeconds == null) R.string.record_after_missing_data
                else R.string.failed_recording_hint
            ),
            style = CapType.secondary,
            color = colors.onCanvasSecondary,
            textAlign = TextAlign.Center,
        )
    } else if (item.shareUrl != null) {
        if (status == RecentStatus.Ready && item.linkCopied) {
            Text(
                stringResource(R.string.after_copied),
                style = CapType.secondary,
                color = colors.onCanvasSecondary,
            )
        }
        Text(
            item.shareUrl.removePrefix("https://"),
            style = CapType.control,
            color = colors.link,
            textAlign = TextAlign.Center,
            modifier = Modifier.testTag("afterShareUrl"),
        )
    }
}

@Composable
private fun RecordingActions(
    item: RecentRecording,
    onOpenCap: (String) -> Unit,
    onRecordAnother: () -> Unit,
) {
    val context = LocalContext.current
    val failed = item.status is RecentStatus.Failed
    val open = stringResource(R.string.after_open_cap)
    val record = stringResource(R.string.after_record_another)
    FlowRow(
        Modifier.fillMaxWidth().padding(top = 8.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        if (!failed) {
            TextButton(
                onClick = {
                    val send =
                        Intent(Intent.ACTION_SEND)
                            .setType("text/plain")
                            .putExtra(Intent.EXTRA_TEXT, item.shareUrl)
                    context.startActivity(Intent.createChooser(send, null))
                },
                enabled = item.shareUrl != null,
                modifier = Modifier.testTag("afterShare"),
            ) {
                Text(stringResource(R.string.after_share), style = CapType.control)
            }
        }
        TextButton(
            onClick = { item.capId?.let(onOpenCap) },
            enabled = !failed && item.capId != null,
            modifier = Modifier.testTag("afterOpenCap").semantics { contentDescription = open },
        ) {
            Text(open, style = CapType.control)
        }
        TextButton(
            onClick = onRecordAnother,
            modifier =
                Modifier.testTag("afterRecordAnother").semantics { contentDescription = record },
        ) {
            Text(stringResource(R.string.record_again), style = CapType.control)
        }
    }
}

@Composable
private fun RenameDialog(initialTitle: String, onDismiss: () -> Unit, onSave: (String) -> Unit) {
    var title by rememberSaveable { mutableStateOf(initialTitle) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.after_rename_title)) },
        text = {
            OutlinedTextField(
                value = title,
                onValueChange = { title = it },
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("afterRenameField"),
            )
        },
        confirmButton = {
            TextButton(
                onClick = { onSave(title.trim()) },
                enabled = title.isNotBlank(),
                modifier = Modifier.testTag("afterRenameSave"),
            ) {
                Text(stringResource(R.string.after_rename_save))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.after_rename_cancel)) }
        },
    )
}

internal fun formatDuration(seconds: Double): String = recordingClock(seconds.roundToInt().toLong())
