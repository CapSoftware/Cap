package so.cap.mobile.features.cap

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapConfirm

/** Once the owner is blocked the page behind it closes, and this with it. */
@Composable
internal fun BlockDialog(
    ownerName: String,
    onBlock: suspend () -> CapApiError?,
    onDismiss: () -> Unit,
) {
    val blocking = rememberSheetTask()
    CapConfirm(
        title =
            stringResource(
                R.string.cap_block_title,
                ownerName.ifEmpty { stringResource(R.string.cap_block_someone) },
            ),
        body = stringResource(R.string.cap_block_message),
        act = stringResource(R.string.cap_block_confirm),
        onAct = { blocking.run(onBlock) },
        onDismiss = onDismiss,
        staysOpen = true,
        isActing = blocking.isRunning,
        problem = blocking.problem?.description,
    )
}
