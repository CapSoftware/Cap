package so.cap.mobile.features.record

import android.os.Build
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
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

@Composable
private fun SettingsSteps() {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        // Large text needs the room for the button underneath.
        if (LocalDensity.current.fontScale <= 1.3f) SettingsSwitch()
        Text(
            stringResource(
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
                    R.string.overlay_sheet_steps_list
                else R.string.overlay_sheet_steps
            ),
            style = CapType.bodyText,
            color = CapTheme.colors.onCanvasSecondary,
        )
    }
}

/** The row to look for on the Settings page that opens next, with its switch turning on. */
@Composable
private fun SettingsSwitch() {
    val colors = CapTheme.colors
    var on by remember { mutableStateOf(false) }
    val travel by
        animateFloatAsState(if (on) 1f else 0f, tween(420, delayMillis = 700), label = "switch")
    LaunchedEffect(Unit) { on = true }
    Row(
        Modifier.fillMaxWidth()
            .border(1.dp, colors.hairline, RoundedCornerShape(CapTheme.cardRadius))
            .padding(horizontal = 16.dp, vertical = 14.dp)
            .clearAndSetSemantics {},
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Image(painterResource(R.drawable.ic_cap_glyph), null, Modifier.size(32.dp))
        Column(Modifier.weight(1f)) {
            Text(stringResource(R.string.overlay_sheet_app), style = CapType.rowTitle)
            Text(
                stringResource(R.string.overlay_sheet_switch),
                style = CapType.secondary,
                color = colors.onCanvasSecondary,
            )
        }
        Row(
            Modifier.size(52.dp, 32.dp).drawBehind {
                drawRoundRect(
                    lerp(colors.switchOffTrack, colors.action, travel),
                    cornerRadius = CornerRadius(size.height / 2),
                )
                val inset = size.height / 2
                drawCircle(
                    colors.onAction,
                    radius = size.height * .38f,
                    center = Offset(inset + (size.width - inset * 2) * travel, size.height / 2),
                )
            }
        ) {}
    }
}
