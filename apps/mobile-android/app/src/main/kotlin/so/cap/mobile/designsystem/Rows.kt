package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

@Composable
fun CapIconButton(
    @DrawableRes icon: Int,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    tint: Color = LocalContentColor.current,
) {
    Box(
        modifier =
            modifier
                .defaultMinSize(minWidth = CapTheme.touchTarget, minHeight = CapTheme.touchTarget)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painter = painterResource(icon),
            contentDescription = label,
            modifier = Modifier.size(24.dp),
            tint = if (enabled) tint else tint.copy(alpha = 0.38f),
        )
    }
}

@Composable
fun CapTopBar(
    modifier: Modifier = Modifier,
    title: String? = null,
    navigation: @Composable () -> Unit = {},
    actions: @Composable RowScope.() -> Unit = {},
) {
    Row(
        modifier.fillMaxWidth().defaultMinSize(minHeight = 64.dp).padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        navigation()
        if (title == null) {
            Spacer(Modifier.weight(1f))
        } else {
            Text(
                text = title,
                modifier = Modifier.weight(1f).padding(horizontal = 6.dp).semantics { heading() },
                style = CapType.panelHeading,
            )
        }
        actions()
    }
}

@Composable
fun CapHairline(modifier: Modifier = Modifier) {
    Box(modifier.fillMaxWidth().height(CapTheme.hairline).background(CapTheme.colors.hairline))
}

@Composable
fun ScreenTitleBlock(
    title: String,
    modifier: Modifier = Modifier,
    description: String? = null,
) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            text = title,
            color = MaterialTheme.colorScheme.onBackground,
            style = CapType.panelHeading,
        )
        if (description != null) {
            Text(
                text = description,
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.bodyText,
            )
        }
    }
}

@Composable
fun CapHairlineRow(
    modifier: Modifier = Modifier,
    minHeight: Dp = 60.dp,
    topHairline: Boolean = true,
    bottomHairline: Boolean = false,
    contentPadding: PaddingValues = PaddingValues(0.dp),
    horizontalArrangement: Arrangement.Horizontal = Arrangement.SpaceBetween,
    content: @Composable RowScope.() -> Unit,
) {
    Column(modifier) {
        if (topHairline) CapHairline()
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .defaultMinSize(minHeight = minHeight)
                    .padding(contentPadding),
            horizontalArrangement = horizontalArrangement,
            verticalAlignment = Alignment.CenterVertically,
            content = content,
        )
        if (bottomHairline) CapHairline()
    }
}

@Composable
fun CapRadioRow(
    title: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    bottomHairline: Boolean = true,
) {
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = if (subtitle == null) CapTheme.touchTarget else 76.dp)
                .selectable(selected = selected, onClick = onClick, role = Role.RadioButton),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                text = title,
                color =
                    if (selected || subtitle != null) MaterialTheme.colorScheme.onSurface
                    else CapTheme.colors.onCanvasSecondary,
                style = CapType.control,
            )
            if (subtitle != null) {
                Text(
                    text = subtitle,
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary,
                )
            }
        }
        if (selected) {
            Icon(
                painter = painterResource(R.drawable.ic_cap_check),
                contentDescription = null,
                modifier = Modifier.size(if (subtitle == null) 20.dp else 22.dp),
                tint = CapTheme.colors.link,
            )
        }
    }
    if (bottomHairline) CapHairline()
}

@Composable
fun CapScopeSegmentedControl(
    options: List<String>,
    selectedIndex: Int,
    onSelected: (Int) -> Unit,
    modifier: Modifier = Modifier,
    trailing: @Composable () -> Unit = {},
) {
    Box(modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                modifier =
                    Modifier.weight(1f).horizontalScroll(rememberScrollState()).selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(22.dp),
            ) {
                val underline = CapTheme.colors.focus
                options.forEachIndexed { index, label ->
                    val selected = index == selectedIndex
                    Text(
                        text = label,
                        modifier =
                            Modifier.defaultMinSize(
                                    minWidth = CapTheme.touchTarget,
                                    minHeight = CapTheme.touchTarget,
                                )
                                .selectable(
                                    selected = selected,
                                    onClick = { onSelected(index) },
                                    role = Role.Tab,
                                )
                                .drawBehind {
                                    if (selected) {
                                        drawRect(
                                            color = underline,
                                            topLeft = Offset(0f, size.height - 3.dp.toPx()),
                                            size = Size(size.width, 3.dp.toPx()),
                                        )
                                    }
                                }
                                .wrapContentSize(Alignment.Center),
                        color =
                            if (selected) MaterialTheme.colorScheme.onSurface
                            else CapTheme.colors.onCanvasSecondary,
                        style = if (selected) CapType.control else CapType.bodyText,
                    )
                }
            }
            trailing()
        }
        CapHairline(Modifier.align(Alignment.BottomCenter))
    }
}
