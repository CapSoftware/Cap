package so.cap.mobile.features.cap

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.kit.ContentReportReason
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapSheet

@Composable
internal fun ReportDialog(onReport: (ContentReportReason) -> Unit, onDismiss: () -> Unit) {
    CapSheet(
        onDismiss = onDismiss,
        title = stringResource(R.string.cap_report_title),
        closeLabel = stringResource(R.string.action_cancel),
    ) {
        CapListGroup {
            ContentReportReason.entries.forEach { reason ->
                CapListRow(
                    reason.title,
                    onClick = { close { onReport(reason) } },
                    chevron = false,
                )
            }
        }
    }
}
