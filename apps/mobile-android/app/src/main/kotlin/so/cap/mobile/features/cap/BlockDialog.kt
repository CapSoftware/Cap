package so.cap.mobile.features.cap

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun BlockDialog(ownerName: String, onBlock: () -> Unit, onDismiss: () -> Unit) {
    CapSheet(
        onDismiss = onDismiss,
        title =
            stringResource(
                R.string.cap_block_title,
                ownerName.ifEmpty { stringResource(R.string.cap_block_someone) },
            ),
        closeLabel = stringResource(R.string.action_cancel),
    ) {
        Text(
            stringResource(R.string.cap_block_message),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
        )
        CapButton(
            stringResource(R.string.cap_block_confirm),
            onClick = { close(onBlock) },
            modifier = Modifier.fillMaxWidth().padding(top = 20.dp),
            style = CapButtonStyle.Destructive,
        )
    }
}
