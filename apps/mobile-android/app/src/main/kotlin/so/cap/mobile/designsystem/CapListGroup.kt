package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.Measurable
import androidx.compose.ui.layout.ParentDataModifier
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp

@Composable
fun CapListGroup(
    modifier: Modifier = Modifier,
    title: String? = null,
    footer: String? = null,
    content: @Composable () -> Unit,
) {
    Column(modifier.fillMaxWidth()) {
        if (title != null) {
            Text(
                text = title,
                modifier =
                    Modifier.padding(start = 16.dp, end = 16.dp, bottom = 8.dp).semantics {
                        heading()
                    },
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
            )
        }
        GroupBody(content)
        if (footer != null) {
            Text(
                text = footer,
                modifier = Modifier.padding(start = 16.dp, top = 8.dp, end = 16.dp),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.caption,
            )
        }
    }
}

@Composable
private fun GroupBody(content: @Composable () -> Unit) {
    val lines = remember { GroupLines() }
    val hairline = CapTheme.colors.hairline
    val rightToLeft = LocalLayoutDirection.current == LayoutDirection.Rtl
    val shape = RoundedCornerShape(CapTheme.groupRadius)
    Layout(
        content = content,
        modifier =
            Modifier.fillMaxWidth().clip(shape).background(CapTheme.colors.panel).drawBehind {
                val stroke = CapTheme.hairline.toPx()
                lines.offsets.forEachIndexed { index, y ->
                    val inset = lines.insets[index].toPx()
                    drawRect(
                        hairline,
                        topLeft = Offset(if (rightToLeft) 0f else inset, y - stroke / 2),
                        size = Size(size.width - inset, stroke),
                    )
                }
            },
    ) { measurables, constraints ->
        val placeables = measurables.map { it.measure(constraints.copy(minHeight = 0)) }
        lines.offsets = placeables.dropLast(1).runningFold(0f) { y, row -> y + row.height }.drop(1)
        lines.insets = measurables.drop(1).map { it.dividerInset }
        layout(constraints.maxWidth, placeables.sumOf { it.height }) {
            var y = 0
            placeables.forEach {
                it.placeRelative(0, y)
                y += it.height
            }
        }
    }
}

private class GroupLines {
    var offsets: List<Float> = emptyList()
    var insets: List<Dp> = emptyList()
}

private data class DividerInset(val inset: Dp) : ParentDataModifier {
    override fun Density.modifyParentData(parentData: Any?): Any = this@DividerInset
}

private val Measurable.dividerInset: Dp
    get() = (parentData as? DividerInset)?.inset ?: 16.dp

@Composable
fun CapListRow(
    title: String,
    modifier: Modifier = Modifier,
    @DrawableRes icon: Int? = null,
    detail: String? = null,
    value: String? = null,
    onClick: (() -> Unit)? = null,
    enabled: Boolean = true,
    chevron: Boolean = onClick != null,
    leading: (@Composable () -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    RowFrame(
        modifier =
            modifier
                .then(DividerInset(if (icon != null || leading != null) 52.dp else 16.dp))
                .then(
                    if (onClick != null) {
                        Modifier.clickable(
                            enabled = enabled,
                            role = Role.Button,
                            onClick = onClick,
                        )
                    } else Modifier
                ),
        title = title,
        icon = icon,
        detail = detail,
        enabled = enabled,
        leading = leading,
    ) {
        if (value != null) {
            Text(
                text = value,
                modifier = Modifier.weight(1f, fill = false),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.bodyText,
                textAlign = TextAlign.End,
            )
        }
        trailing?.invoke()
        if (chevron) CapChevron()
    }
}

@Composable
fun CapSwitchRow(
    title: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    @DrawableRes icon: Int? = null,
    detail: String? = null,
    enabled: Boolean = true,
) {
    val haptics = rememberCapHaptics()
    val interactions = remember { MutableInteractionSource() }
    val pressed by interactions.collectIsPressedAsState()
    RowFrame(
        modifier =
            modifier
                .then(DividerInset(if (icon != null) 52.dp else 16.dp))
                .toggleable(
                    value = checked,
                    interactionSource = interactions,
                    indication = null,
                    enabled = enabled,
                    role = Role.Switch,
                    onValueChange = {
                        haptics.detent()
                        onCheckedChange(it)
                    },
                ),
        title = title,
        icon = icon,
        detail = detail,
        enabled = enabled,
    ) {
        CapSwitchTrack(checked, pressed = pressed, enabled = enabled)
    }
}

@Composable
fun CapChoiceRow(
    title: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    @DrawableRes icon: Int? = null,
    detail: String? = null,
    enabled: Boolean = true,
    leading: (@Composable () -> Unit)? = null,
) {
    val haptics = rememberCapHaptics()
    RowFrame(
        modifier =
            modifier
                .then(DividerInset(if (icon != null || leading != null) 52.dp else 16.dp))
                .selectable(
                    selected = selected,
                    enabled = enabled,
                    role = Role.RadioButton,
                    onClick = {
                        if (!selected) haptics.detent()
                        onClick()
                    },
                ),
        title = title,
        icon = icon,
        detail = detail,
        enabled = enabled,
        leading = leading,
    ) {
        if (selected) {
            Icon(
                painterResource(CapIcons.Check),
                contentDescription = null,
                modifier = Modifier.size(22.dp),
                tint = CapTheme.colors.link,
            )
        }
    }
}

@Composable
private fun RowFrame(
    modifier: Modifier,
    title: String,
    @DrawableRes icon: Int?,
    detail: String?,
    enabled: Boolean,
    leading: (@Composable () -> Unit)? = null,
    end: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit,
) {
    val colors = CapTheme.colors
    val ink = if (enabled) colors.onCanvas else colors.onCanvasSecondary
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 56.dp)
                .padding(horizontal = 16.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (leading != null) {
            leading()
        } else if (icon != null) {
            Icon(
                painterResource(icon),
                contentDescription = null,
                modifier = Modifier.size(24.dp),
                tint = ink,
            )
        }
        Column(Modifier.weight(1f)) {
            Text(title, color = ink, style = CapType.control)
            if (detail != null) {
                Text(detail, color = colors.onCanvasSecondary, style = CapType.secondary)
            }
        }
        end()
    }
}

@Composable
fun CapChevron(modifier: Modifier = Modifier) {
    Icon(
        painterResource(CapIcons.ChevronRight),
        contentDescription = null,
        modifier = modifier.size(20.dp),
        tint = CapTheme.colors.mutedControl,
    )
}
