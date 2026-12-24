package so.cap.mobile.features.cap

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapConfirm

@Composable
internal fun BlockDialog(ownerName: String, onBlock: () -> Unit, onDismiss: () -> Unit) {
    CapConfirm(
        title =
            stringResource(
                R.string.cap_block_title,
                ownerName.ifEmpty { stringResource(R.string.cap_block_someone) },
            ),
        body = stringResource(R.string.cap_block_message),
        act = stringResource(R.string.cap_block_confirm),
        onAct = onBlock,
        onDismiss = onDismiss,
    )
}
