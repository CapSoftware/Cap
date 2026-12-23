package so.cap.mobile.features.record

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun FailedRecordingsSheet(
    items: List<RecentRecording>,
    onDismiss: () -> Unit,
    onOpen: (String) -> Unit,
) {
    CapSheet(onDismiss, title = stringResource(R.string.failed_uploads_title)) {
        CapListGroup {
            for (item in items) {
                key(item.jobId) {
                    CapListRow(
                        recordingLabel(item),
                        icon = CapIcons.Replay,
                        onClick = { close { onOpen(item.jobId) } },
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

/** Keeping is the easy way out; discarding for good takes a second, deliberate tap. */
@Composable
internal fun DiscardRecordingSheet(
    label: String?,
    warning: String,
    onDismiss: () -> Unit,
    onDiscard: () -> Unit,
) {
    val colors = CapTheme.colors
    CapSheet(
        onDismiss,
        title = stringResource(R.string.recorder_discard_title),
        closeLabel = null,
    ) {
        if (label != null) Text(label, color = colors.onCanvas, style = CapType.control)
        Text(warning, color = colors.onCanvasSecondary, style = CapType.bodyText)
        CapButton(
            stringResource(R.string.recorder_keep),
            onClick = { close() },
            modifier = Modifier.padding(top = 20.dp).fillMaxWidth().testTag("keepRecording"),
        )
        CapButton(
            stringResource(R.string.discard_failed_recording),
            onClick = { close(onDiscard) },
            modifier =
                Modifier.padding(top = 8.dp).fillMaxWidth().testTag("confirmDiscardRecording"),
            style = CapButtonStyle.Quiet,
        )
    }
}
