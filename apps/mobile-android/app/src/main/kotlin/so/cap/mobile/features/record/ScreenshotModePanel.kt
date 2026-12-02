package so.cap.mobile.features.record

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

enum class ScreenshotDelay(val seconds: Int) {
    THREE(3),
    FIVE(5),
    TEN(10),
}

@Composable
fun ScreenshotModePanel(
    delay: ScreenshotDelay,
    onDelay: (ScreenshotDelay) -> Unit,
    onImport: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHapticFeedback.current
    Column(
        modifier.padding(horizontal = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(22.dp),
    ) {
        DashedPhone {
            Icon(
                painterResource(R.drawable.ic_screenshot_frame),
                contentDescription = null,
                modifier = Modifier.size(40.dp),
                tint = Color.White.copy(alpha = 0.85f),
            )
        }
        PanelText(R.string.screenshot_panel_title, R.string.screenshot_panel_message)
        Row(
            Modifier.clip(CircleShape).background(Color.White.copy(alpha = 0.16f)).padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                painterResource(R.drawable.ic_timer),
                contentDescription = null,
                modifier = Modifier.padding(horizontal = 8.dp).size(16.dp),
                tint = Color.White.copy(alpha = 0.7f),
            )
            ScreenshotDelay.entries.forEach { option ->
                val chosen = option == delay
                val label =
                    pluralStringResource(R.plurals.screenshot_delay, option.seconds, option.seconds)
                Box(
                    Modifier.clip(CircleShape)
                        .background(if (chosen) Color.White else Color.Transparent)
                        .clickable(role = Role.RadioButton) {
                            if (!chosen)
                                haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                            onDelay(option)
                        }
                        .padding(horizontal = 14.dp, vertical = 8.dp)
                        .semantics {
                            contentDescription = label
                            selected = chosen
                        }
                ) {
                    Text(
                        stringResource(R.string.screenshot_delay_short, option.seconds),
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = if (chosen) Color.Black else Color.White,
                    )
                }
            }
        }
        Row(
            Modifier.clip(CircleShape)
                .clickable(role = Role.Button, onClick = onImport)
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(
                painterResource(R.drawable.ic_add_photo_alternate),
                contentDescription = null,
                modifier = Modifier.size(18.dp),
                tint = Color.White,
            )
            Text(
                stringResource(R.string.screenshot_import),
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = Color.White,
            )
        }
    }
}

@Composable
fun ShutterButton(isBusy: Boolean, enabled: Boolean, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by
        animateFloatAsState(if (pressed) 0.9f else 1f, spring(stiffness = 900f), label = "shutter")
    val label = stringResource(R.string.screenshot_capture)
    Box(
        Modifier.size(88.dp)
            .scale(scale)
            .clip(CircleShape)
            .clickable(
                interactionSource = interaction,
                indication = null,
                enabled = enabled && !isBusy,
                role = Role.Button,
                onClick = onClick,
            )
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.size(80.dp).border(5.dp, Color.White, CircleShape))
        Box(
            Modifier.size(64.dp).clip(CircleShape).background(Color.White),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(R.drawable.ic_screenshot_frame),
                contentDescription = null,
                modifier = Modifier.size(28.dp),
                tint = Color.Black,
            )
        }
    }
}
