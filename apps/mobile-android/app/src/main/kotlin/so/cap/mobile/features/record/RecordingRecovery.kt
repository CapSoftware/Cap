package so.cap.mobile.features.record

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun FailedRecordingsButton(items: List<RecentRecording>, onOpen: (String) -> Unit) {
    if (items.isEmpty()) return
    var choosing by rememberSaveable { mutableStateOf(false) }
    val label = pluralStringResource(R.plurals.failed_recordings, items.size, items.size)
    val colors = CapTheme.colors
    BoxWithConstraints {
        val compact = maxWidth < 256.dp
        RecorderRow(
            label,
            modifier =
                Modifier.clip(RoundedCornerShape(12.dp)).testTag("failedRecordings").clickable(
                    role = Role.Button,
                    onClickLabel = stringResource(R.string.review_failed_uploads),
                ) {
                    val item = items.singleOrNull()
                    if (item != null) onOpen(item.jobId) else choosing = true
                },
            color = colors.link,
            leading = { RecorderIcon(CapIcons.Upload, colors.link) },
            trailing = { if (!compact) RecorderIcon(CapIcons.ChevronRight, colors.link) },
        )
    }
    RecorderDivider()
    if (choosing) {
        RecoveryDialog(
            stringResource(R.string.failed_uploads_title),
            onDismiss = { choosing = false },
        ) {
            for (item in items) {
                key(item.jobId) {
                    Text(
                        recordingLabel(item),
                        modifier =
                            Modifier.fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .background(colors.panel)
                                .clickable(role = Role.Button) {
                                    choosing = false
                                    onOpen(item.jobId)
                                }
                                .defaultMinSize(minHeight = 48.dp)
                                .padding(12.dp),
                        style = CapType.control,
                        color = colors.link,
                    )
                }
            }
        }
    }
}

@Composable
internal fun recordingLabel(item: RecentRecording): String {
    val name =
        item.createdAt?.let {
            DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM)
                .withZone(ZoneId.systemDefault())
                .format(it)
        } ?: item.title ?: stringResource(R.string.failed_recording)
    return item.durationSeconds?.let {
        stringResource(R.string.failed_recording_duration, name, formatDuration(it))
    } ?: name
}

@Composable
internal fun DiscardFailedRecording(item: RecentRecording, onDiscard: (String) -> Unit) {
    var confirming by rememberSaveable { mutableStateOf(false) }
    val discard = stringResource(R.string.discard_failed_recording)
    TextButton(
        onClick = { confirming = true },
        modifier =
            Modifier.fillMaxWidth().defaultMinSize(minHeight = 48.dp).testTag("afterDiscard"),
    ) {
        Text(
            discard,
            color = MaterialTheme.colorScheme.error,
            style = CapType.control,
            textAlign = TextAlign.Center,
        )
    }
    if (confirming) {
        RecoveryDialog(
            stringResource(R.string.recorder_discard_title),
            onDismiss = { confirming = false },
        ) {
            Text(recordingLabel(item), style = CapType.control)
            Text(stringResource(R.string.discard_failed_warning), style = CapType.bodyText)
            CapPrimaryButton(
                text = stringResource(R.string.recorder_keep),
                onClick = { confirming = false },
                modifier = Modifier.fillMaxWidth(),
            )
            TextButton(
                onClick = {
                    confirming = false
                    onDiscard(item.jobId)
                },
                modifier =
                    Modifier.fillMaxWidth()
                        .defaultMinSize(minHeight = 48.dp)
                        .testTag("confirmDiscardRecording"),
            ) {
                Text(
                    stringResource(R.string.record_discard_permanently),
                    color = MaterialTheme.colorScheme.error,
                    style = CapType.control,
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
}

@Composable
private fun RecoveryDialog(
    title: String,
    onDismiss: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    Dialog(onDismissRequest = onDismiss) {
        Surface(shape = RoundedCornerShape(20.dp)) {
            Column(
                Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    title,
                    style = CapType.panelHeading,
                    modifier = Modifier.semantics { heading() },
                )
                content()
                TextButton(
                    onClick = onDismiss,
                    modifier = Modifier.fillMaxWidth().defaultMinSize(minHeight = 48.dp),
                ) {
                    Text(stringResource(R.string.action_cancel), style = CapType.control)
                }
            }
        }
    }
}
