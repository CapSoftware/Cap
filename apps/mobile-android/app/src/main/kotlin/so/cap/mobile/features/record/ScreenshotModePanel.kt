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
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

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
    val colors = CapTheme.colors
    val textStyle = cappedAccessoryStyle()
    Row(
        modifier
            .clip(CircleShape)
            .background(colors.quietFill)
            .border(1.dp, colors.hairline, CircleShape)
            .padding(3.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(R.drawable.ic_timer),
            contentDescription = null,
            modifier = Modifier.padding(start = 7.dp, end = 3.dp).size(15.dp),
            tint = colors.textSecondary,
        )
        ScreenshotDelay.entries.forEach { option ->
            val chosen = option == delay
            val label =
                pluralStringResource(R.plurals.screenshot_delay, option.seconds, option.seconds)
            Box(
                Modifier.defaultMinSize(minWidth = 34.dp, minHeight = 38.dp)
                    .clip(CircleShape)
                    .background(if (chosen) colors.text else Color.Transparent)
                    .clickable(role = Role.RadioButton) {
                        if (!chosen) haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        onDelay(option)
                    }
                    .padding(horizontal = 8.dp)
                    .semantics {
                        contentDescription = label
                        selected = chosen
                    },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    stringResource(R.string.screenshot_delay_short, option.seconds),
                    style = textStyle,
                    color = if (chosen) colors.background else colors.text,
                    maxLines = 1,
                    softWrap = false,
                )
            }
        }
        Box(
            Modifier.padding(horizontal = 4.dp)
                .width(1.dp)
                .height(20.dp)
                .background(colors.hairline)
        )
        val importLabel = stringResource(R.string.screenshot_import)
        Row(
            Modifier.defaultMinSize(minHeight = 38.dp)
                .clip(CircleShape)
                .clickable(role = Role.Button, onClick = onImport)
                .padding(horizontal = 10.dp)
                .semantics { contentDescription = importLabel },
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Icon(
                painterResource(R.drawable.ic_add_photo_alternate),
                contentDescription = null,
                modifier = Modifier.size(16.dp),
                tint = colors.text,
            )
            Text(
                stringResource(R.string.screenshot_import_short),
                style = textStyle,
                color = colors.text,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun cappedAccessoryStyle(): TextStyle {
    val fontScale = LocalDensity.current.fontScale
    val style = CapType.smallStrong
    if (fontScale <= 1.3f) return style
    val multiplier = 1.3f / fontScale
    return style.copy(
        fontSize = style.fontSize * multiplier,
        lineHeight = style.lineHeight * multiplier,
    )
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
