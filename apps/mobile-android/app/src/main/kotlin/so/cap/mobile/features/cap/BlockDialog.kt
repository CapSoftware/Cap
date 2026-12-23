package so.cap.mobile.features.cap

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapAlert

@Composable
internal fun BlockDialog(ownerName: String, onBlock: () -> Unit, onDismiss: () -> Unit) {
    CapAlert(
        title =
            stringResource(
                R.string.cap_block_title,
                ownerName.ifEmpty { stringResource(R.string.cap_block_someone) },
            ),
        confirm = stringResource(R.string.cap_block_confirm),
        onConfirm = onBlock,
        onDismiss = onDismiss,
        body = stringResource(R.string.cap_block_message),
        destructive = true,
    )
}
