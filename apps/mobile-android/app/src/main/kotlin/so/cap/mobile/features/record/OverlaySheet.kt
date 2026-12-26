package so.cap.mobile.features.record

import android.os.Build
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.permissions.PermissionContextSheet

@Composable
fun OverlaySheet(
    studio: Boolean,
    onAllow: () -> Unit,
    onNotNow: () -> Unit,
    onDismiss: () -> Unit,
) {
    PermissionContextSheet(
        title = stringResource(R.string.overlay_sheet_title),
        detail =
            stringResource(
                if (studio) R.string.overlay_sheet_studio else R.string.overlay_sheet_message
            ),
        action = stringResource(R.string.overlay_sheet_allow),
        onAllow = onAllow,
        onNotNow = onNotNow,
        onDismiss = onDismiss,
        picture = { SettingsSteps() },
    )
}

/** What to do on Android's own Settings page, which opens next. */
@Composable
private fun SettingsSteps() {
    Text(
        stringResource(
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) R.string.overlay_sheet_steps_list
            else R.string.overlay_sheet_steps
        ),
        style = CapType.bodyText,
        color = CapTheme.colors.onCanvasSecondary,
    )
}
