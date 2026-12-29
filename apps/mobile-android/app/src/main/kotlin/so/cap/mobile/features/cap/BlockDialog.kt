package so.cap.mobile.features.cap

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun BlockDialog(ownerName: String, onBlock: () -> Unit, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = CapTheme.colors.canvas,
        title = {
            Text(
                stringResource(
                    R.string.cap_block_title,
                    ownerName.ifEmpty { stringResource(R.string.cap_block_someone) },
                ),
                style = CapType.panelHeading,
            )
        },
        text = { Text(stringResource(R.string.cap_block_message), style = CapType.bodyText) },
        confirmButton = {
            TextButton(
                onClick = onBlock,
                colors =
                    ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
            ) {
                Text(stringResource(R.string.cap_block_confirm))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.action_cancel)) }
        },
    )
}
