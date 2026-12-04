package so.cap.mobile.designsystem

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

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
            style = CapType.screenTitle,
        )
        if (description != null) {
            Text(text = description, color = CapTheme.colors.textSecondary, style = CapType.body)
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
                .defaultMinSize(minHeight = if (subtitle == null) 48.dp else 76.dp)
                .selectable(selected = selected, onClick = onClick, role = Role.RadioButton),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                text = title,
                color =
                    if (selected || subtitle != null) MaterialTheme.colorScheme.onSurface
                    else CapTheme.colors.textSecondary,
                style = if (subtitle == null) CapType.rowTitle else CapType.panelTitle,
            )
            if (subtitle != null) {
                Text(
                    text = subtitle,
                    color = CapTheme.colors.textSecondary,
                    style = CapType.metadata,
                )
            }
        }
        if (selected) {
            Icon(
                painter = painterResource(R.drawable.ic_cap_check),
                contentDescription = null,
                modifier = Modifier.size(if (subtitle == null) 20.dp else 22.dp),
                tint = CapTheme.colors.blue,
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
    Box(modifier.fillMaxWidth().height(45.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(22.dp)) {
                val underline = MaterialTheme.colorScheme.onSurface
                options.forEachIndexed { index, label ->
                    val selected = index == selectedIndex
                    Text(
                        text = label,
                        modifier =
                            Modifier.defaultMinSize(minWidth = CapTheme.touchTarget)
                                .height(CapTheme.touchTarget)
                                .selectable(
                                    selected = selected,
                                    onClick = { onSelected(index) },
                                    role = Role.Tab,
                                )
                                .drawBehind {
                                    if (selected) {
                                        drawRect(
                                            color = underline,
                                            topLeft = Offset(0f, size.height - 2.dp.toPx()),
                                            size = Size(size.width, 2.dp.toPx()),
                                        )
                                    }
                                }
                                .wrapContentSize(Alignment.Center),
                        color =
                            if (selected) MaterialTheme.colorScheme.onSurface
                            else CapTheme.colors.textSecondary,
                        style =
                            CapType.body.copy(
                                fontWeight =
                                    if (selected) FontWeight.SemiBold else FontWeight.Medium
                            ),
                    )
                }
            }
            trailing()
        }
        CapHairline(Modifier.align(Alignment.BottomCenter))
    }
}
