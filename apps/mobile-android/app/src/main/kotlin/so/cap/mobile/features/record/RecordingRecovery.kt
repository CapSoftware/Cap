package so.cap.mobile.features.record

import android.text.format.DateUtils
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.RecordingUploads
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun FailedRecordingsSheet(
    items: List<RecentRecording>,
    recordings: RecordingUploads,
    onDismiss: () -> Unit,
    onOpen: (String) -> Unit,
) {
    CapSheet(onDismiss, title = stringResource(R.string.failed_uploads_title)) {
        CapListGroup {
            for (item in items) {
                key(item.jobId) {
                    val picture by rememberRecordingPicture(recordings, item.jobId)
                    CapListRow(
                        recordedAt(item),
                        value = item.durationSeconds?.let(::formatDuration),
                        onClick = { close { onOpen(item.jobId) } },
                        leading = {
                            RecordingPicture(
                                picture,
                                cap = null,
                                Modifier.size(24.dp, 36.dp).clip(RoundedCornerShape(6.dp)),
                            )
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun recordedAt(item: RecentRecording): String {
    val context = LocalContext.current
    return item.createdAt?.let {
        DateUtils.getRelativeDateTimeString(
                context,
                it.toEpochMilli(),
                DateUtils.DAY_IN_MILLIS,
                2 * DateUtils.DAY_IN_MILLIS,
                0,
            )
            .toString()
    } ?: item.title ?: stringResource(R.string.failed_recording)
}

@Composable
internal fun recordingLabel(item: RecentRecording): String =
    item.durationSeconds?.let {
        stringResource(R.string.failed_recording_duration, recordedAt(item), formatDuration(it))
    } ?: recordedAt(item)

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
