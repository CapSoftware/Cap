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
import androidx.compose.runtime.Stable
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
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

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

/** For a row that wraps a [CapListRow], which would otherwise hide where its title starts. */
@Stable
internal fun Modifier.dividerAfterLeading(width: Dp): Modifier = then(DividerInset(28.dp + width))

private val Measurable.dividerInset: Dp
    get() = (parentData as? DividerInset)?.inset ?: 16.dp

@Composable
private fun titleInset(hasIcon: Boolean, leadingWidth: Dp? = null): Dp =
    when {
        leadingWidth != null -> 28.dp + leadingWidth
        hasIcon -> 28.dp + capIconSize(24.dp)
        else -> 16.dp
    }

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
    leadingWidth: Dp = 24.dp,
    trailing: (@Composable () -> Unit)? = null,
) {
    RowFrame(
        modifier =
            modifier
                .then(
                    DividerInset(titleInset(icon != null, leadingWidth.takeIf { leading != null }))
                )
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
        value = value,
        leading = leading,
    ) {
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
                .then(DividerInset(titleInset(icon != null)))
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
    leadingWidth: Dp = 24.dp,
) {
    val haptics = rememberCapHaptics()
    RowFrame(
        modifier =
            modifier
                .then(
                    DividerInset(titleInset(icon != null, leadingWidth.takeIf { leading != null }))
                )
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
                modifier = Modifier.size(capIconSize(22.dp)),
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
    value: String? = null,
    leading: (@Composable () -> Unit)? = null,
    end: @Composable () -> Unit,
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
                modifier = Modifier.size(capIconSize(24.dp)),
                tint = ink,
            )
        }
        TitleAndValue(Modifier.weight(1f)) {
            Column {
                Text(title, color = ink, style = CapType.control)
                if (detail != null) {
                    Text(detail, color = colors.onCanvasSecondary, style = CapType.secondary)
                }
            }
            if (value != null) {
                Text(value, color = colors.onCanvasSecondary, style = CapType.bodyText)
            }
        }
        end()
    }
}

/** The value sits at the end of the line, or under the title when it would crowd it. */
@Composable
private fun TitleAndValue(modifier: Modifier, content: @Composable () -> Unit) {
    Layout(content, modifier) { measurables, constraints ->
        val width = constraints.maxWidth
        val loose = constraints.copy(minWidth = 0, minHeight = 0)
        val valueWidth = measurables.getOrNull(1)?.maxIntrinsicWidth(Constraints.Infinity) ?: 0
        val taken = if (valueWidth == 0) 0 else valueWidth + 12.dp.roundToPx()
        val titleWidth = measurables[0].maxIntrinsicWidth(Constraints.Infinity)
        val stacked = titleWidth + taken > width && taken > width * 0.45f
        val title =
            measurables[0].measure(if (stacked) loose else loose.copy(maxWidth = width - taken))
        val value = measurables.getOrNull(1)?.measure(loose)
        val valueHeight = value?.height ?: 0
        val height = if (stacked) title.height + valueHeight else maxOf(title.height, valueHeight)
        layout(width, height) {
            if (stacked) {
                title.placeRelative(0, 0)
                value?.placeRelative(0, title.height)
            } else {
                title.placeRelative(0, (height - title.height) / 2)
                value?.placeRelative(width - value.width, (height - valueHeight) / 2)
            }
        }
    }
}

/**
 * What a row ends in. Every kind takes the same width and its ink reaches the edge, so the values
 * beside them share one line whatever the row does.
 */
enum class CapRowEnd(
    @param:DrawableRes internal val icon: Int,
    internal val square: Dp,
    internal val inkEnd: Float,
) {
    Opens(CapIcons.ChevronRight, 20.dp, 16.625f / 24f),
    Chooses(CapIcons.ChevronDown, 20.dp, 19.375f / 24f),
    LeavesCap(CapIcons.External, 18.dp, 20.375f / 24f),
}

@Composable
fun CapRowEnd(kind: CapRowEnd, modifier: Modifier = Modifier) {
    Icon(
        painterResource(kind.icon),
        contentDescription = null,
        modifier =
            modifier.endingAtInk(kind.inkEnd, capIconSize(13.dp)).size(capIconSize(kind.square)),
        tint = CapTheme.colors.mutedControl,
    )
}

private fun Modifier.endingAtInk(inkEnd: Float, box: Dp) = layout { measurable, _ ->
    val icon = measurable.measure(Constraints())
    val width = box.roundToPx()
    layout(width, icon.height) {
        icon.placeRelative(width - (icon.width * inkEnd).roundToInt(), 0)
    }
}

@Composable fun CapChevron(modifier: Modifier = Modifier) = CapRowEnd(CapRowEnd.Opens, modifier)
