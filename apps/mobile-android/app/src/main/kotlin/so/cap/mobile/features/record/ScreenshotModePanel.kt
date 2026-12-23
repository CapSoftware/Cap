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
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapSwitchTrack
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
    wholePage: Boolean,
    onWholePage: (Boolean) -> Unit,
    onImport: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHapticFeedback.current
    val colors = CapTheme.colors
    Column(modifier.fillMaxWidth()) {
        FlowRow(
            Modifier.fillMaxWidth().heightIn(min = 76.dp).padding(vertical = 12.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                Modifier.heightIn(min = 48.dp).padding(end = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(Modifier.width(26.dp), contentAlignment = Alignment.Center) {
                    RecorderIcon(CapIcons.Timer)
                }
                Text(
                    stringResource(R.string.record_delay),
                    style = CapType.control,
                    color = colors.onCanvas,
                )
            }
            FlowRow(
                Modifier.selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                ScreenshotDelay.entries.forEach { option ->
                    val chosen = option == delay
                    val label =
                        pluralStringResource(
                            R.plurals.screenshot_delay,
                            option.seconds,
                            option.seconds,
                        )
                    val shape = RoundedCornerShape(12.dp)
                    Box(
                        Modifier.defaultMinSize(minWidth = 56.dp, minHeight = 48.dp)
                            .clip(shape)
                            .background(
                                if (chosen) colors.action.copy(alpha = .14f) else colors.panel
                            )
                            .then(
                                if (chosen) Modifier.border(1.dp, colors.link, shape) else Modifier
                            )
                            .selectable(chosen, role = Role.RadioButton) {
                                if (!chosen) {
                                    haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                                    onDelay(option)
                                }
                            }
                            .semantics { contentDescription = label }
                            .padding(horizontal = 8.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            stringResource(R.string.screenshot_delay_short, option.seconds),
                            style = CapType.control,
                            color = if (chosen) colors.link else colors.onCanvas,
                        )
                    }
                }
            }
        }
        RecorderDivider()
        RecorderRow(
            stringResource(R.string.long_screenshot_whole_page),
            Modifier.toggleable(wholePage, role = Role.Switch, onValueChange = onWholePage),
            leading = { RecorderIcon(CapIcons.LongScreenshot) },
            trailing = { CapSwitchTrack(wholePage) },
        )
        RecorderDivider()
        val importLabel = stringResource(R.string.screenshot_import)
        RecorderRow(
            importLabel,
            Modifier.clip(RoundedCornerShape(12.dp))
                .clickable(role = Role.Button, onClick = onImport)
                .semantics { contentDescription = importLabel },
            color = colors.link,
            leading = { RecorderIcon(CapIcons.ImageAdd, colors.link) },
            trailing = { RecorderIcon(CapIcons.ChevronRight, colors.link) },
        )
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
                painterResource(CapIcons.Screenshot),
                contentDescription = null,
                modifier = Modifier.size(28.dp),
                tint = Color.Black,
            )
        }
    }
}
