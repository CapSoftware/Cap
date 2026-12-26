package so.cap.mobile.features.cap

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import so.cap.kit.CapApiError
import so.cap.kit.ContentReportReason
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSpinner

@Composable
internal fun ReportDialog(
    onReport: suspend (ContentReportReason) -> CapApiError?,
    onReported: () -> Unit,
    onDismiss: () -> Unit,
) {
    val sending = rememberSheetTask()
    var chosen by rememberSaveable { mutableStateOf<ContentReportReason?>(null) }
    CapSheet(
        onDismiss = onDismiss,
        title = stringResource(R.string.cap_report_title),
        dismissible = !sending.isRunning,
        typing = false,
        closeLabel = stringResource(R.string.action_cancel),
    ) {
        LaunchedEffect(sending.isDone) { if (sending.isDone) close(onReported) }
        CapListGroup {
            ContentReportReason.entries.forEach { reason ->
                CapListRow(
                    reason.title,
                    onClick = {
                        chosen = reason
                        sending.run { onReport(reason) }
                    },
                    enabled = !sending.isRunning,
                    chevron = false,
                    trailing =
                        if (sending.isRunning && chosen == reason) ({ CapSpinner() }) else null,
                )
            }
        }
        SheetProblem(sending.problem?.description)
    }
}
