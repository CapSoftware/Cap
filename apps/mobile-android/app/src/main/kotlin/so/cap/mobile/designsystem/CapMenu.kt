package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp

@Composable
fun CapMenu(
    expanded: Boolean,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    offset: DpOffset = DpOffset(0.dp, 4.dp),
    content: @Composable ColumnScope.() -> Unit,
) {
    CapRaisedTheme {
        val colors = CapTheme.colors
        DropdownMenu(
            expanded = expanded,
            onDismissRequest = onDismiss,
            modifier = modifier.widthIn(min = 216.dp, max = 320.dp),
            offset = offset,
            shape = RoundedCornerShape(18.dp),
            containerColor = colors.canvas,
            tonalElevation = 0.dp,
            shadowElevation = 12.dp,
            border = if (colors.isDark) BorderStroke(CapTheme.hairline, colors.hairline) else null,
            content = content,
        )
    }
}

@Composable
fun CapMenuItem(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    @DrawableRes icon: Int? = null,
    detail: String? = null,
    selected: Boolean? = null,
    enabled: Boolean = true,
) {
    val colors = CapTheme.colors
    val ink = if (enabled) colors.onCanvas else colors.onCanvasSecondary.copy(alpha = 0.6f)
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = CapTheme.touchTarget)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .semantics { if (selected != null) this.selected = selected }
                .padding(horizontal = 16.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) {
            Icon(
                painterResource(icon),
                contentDescription = null,
                modifier = Modifier.size(20.dp),
                tint = ink,
            )
        }
        Column(Modifier.weight(1f)) {
            Text(text, color = ink, style = CapType.control)
            if (detail != null) {
                Text(detail, color = colors.onCanvasSecondary, style = CapType.caption)
            }
        }
        if (selected == true) {
            Icon(
                painterResource(CapIcons.Check),
                contentDescription = null,
                modifier = Modifier.size(20.dp),
                tint = colors.link,
            )
        }
    }
}

@Composable
fun CapMenuDivider() {
    Box(
        Modifier.padding(vertical = 6.dp)
            .fillMaxWidth()
            .height(CapTheme.hairline)
            .background(CapTheme.colors.hairline)
    )
}
