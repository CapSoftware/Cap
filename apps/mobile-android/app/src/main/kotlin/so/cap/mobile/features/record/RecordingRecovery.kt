package so.cap.mobile.features.record

import android.text.format.DateUtils
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.RecordingUploads
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.designsystem.CapConfirm
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapSheet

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
internal fun DiscardRecordingSheet(body: String, onDismiss: () -> Unit, onDiscard: () -> Unit) {
    CapConfirm(
        title = stringResource(R.string.recorder_discard_title),
        body = body,
        act = stringResource(R.string.discard_failed_recording),
        onAct = onDiscard,
        onDismiss = onDismiss,
    )
}
