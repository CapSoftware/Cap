package so.cap.mobile.features.record

import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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
fun OverlaySheet(
    studio: Boolean,
    onAllow: () -> Unit,
    onNotNow: () -> Unit,
    onDismiss: () -> Unit,
) {
    CapSheet(
        onDismiss = onDismiss,
        title = stringResource(R.string.overlay_sheet_title),
        closeLabel = null,
    ) {
        Text(
            stringResource(
                if (studio) R.string.overlay_sheet_studio else R.string.overlay_sheet_message
            ),
            style = CapType.reading,
        )
        Spacer(Modifier.height(10.dp))
        Text(
            stringResource(R.string.overlay_sheet_steps),
            style = CapType.bodyText,
            color = CapTheme.colors.onCanvasSecondary,
        )
        Spacer(Modifier.height(22.dp))
        CapButton(stringResource(R.string.overlay_sheet_allow), onAllow, Modifier.fillMaxWidth())
        CapButton(
            stringResource(R.string.overlay_sheet_not_now),
            onNotNow,
            Modifier.fillMaxWidth(),
            style = CapButtonStyle.Plain,
        )
        Spacer(Modifier.height(8.dp))
    }
}
