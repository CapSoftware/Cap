package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.isSpecified
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

enum class CapButtonStyle {
    Primary,
    Quiet,
    Plain,
    Destructive,
}

enum class CapButtonSize(internal val height: Dp, internal val radius: Dp, internal val inset: Dp) {
    Large(56.dp, CapTheme.actionRadius, 20.dp),
    Medium(48.dp, 14.dp, 16.dp),
}

@Composable
fun CapButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    style: CapButtonStyle = CapButtonStyle.Primary,
    size: CapButtonSize = CapButtonSize.Large,
    @DrawableRes icon: Int? = null,
    enabled: Boolean = true,
    loading: Boolean = false,
) {
    val loadingLabel = stringResource(R.string.button_loading_label, text)
    CapButton(
        onClick = onClick,
        modifier = modifier,
        style = style,
        size = size,
        enabled = enabled && !loading,
        dimmed = !enabled,
    ) {
        if (loading) {
            CapSpinner()
        } else if (icon != null) {
            Icon(
                painterResource(icon),
                contentDescription = null,
                modifier = Modifier.size(capIconSize(20.dp)),
            )
        }
        Text(
            text = text,
            modifier =
                if (loading) Modifier.semantics { contentDescription = loadingLabel } else Modifier,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
fun CapButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    style: CapButtonStyle = CapButtonStyle.Primary,
    size: CapButtonSize = CapButtonSize.Large,
    enabled: Boolean = true,
    dimmed: Boolean = !enabled,
    content: @Composable RowScope.() -> Unit,
) {
    val colors = CapTheme.colors
    val container =
        when {
            style == CapButtonStyle.Plain || dimmed -> Color.Transparent
            style == CapButtonStyle.Primary -> colors.action
            style == CapButtonStyle.Quiet -> colors.quietFill
            else -> colors.onCanvas
        }
    val label =
        when {
            dimmed -> colors.onCanvasSecondary
            style == CapButtonStyle.Primary -> colors.onAction
            style == CapButtonStyle.Quiet -> colors.onCanvas
            style == CapButtonStyle.Plain -> colors.link
            else -> colors.canvas
        }
    val shape = RoundedCornerShape(size.radius)
    Box(
        modifier =
            modifier
                .defaultMinSize(minWidth = CapTheme.touchTarget, minHeight = size.height)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .background(container, shape)
                .switchedOff(dimmed && style != CapButtonStyle.Plain, shape),
        contentAlignment = Alignment.Center,
        propagateMinConstraints = false,
    ) {
        CompositionLocalProvider(LocalContentColor provides label) {
            ProvideTextStyle(CapType.control) {
                Row(
                    modifier =
                        Modifier.padding(
                            PaddingValues(
                                horizontal =
                                    if (style == CapButtonStyle.Plain) 12.dp else size.inset,
                                vertical = 10.dp,
                            )
                        ),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    content = content,
                )
            }
        }
    }
}

@Composable
fun CapIconButton(
    @DrawableRes icon: Int,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    tint: Color = Color.Unspecified,
    style: CapButtonStyle = CapButtonStyle.Plain,
) {
    val colors = CapTheme.colors
    val container =
        when {
            style == CapButtonStyle.Plain || !enabled -> Color.Transparent
            style == CapButtonStyle.Primary -> colors.action
            style == CapButtonStyle.Quiet -> colors.quietFill
            else -> colors.onCanvas
        }
    val glyph =
        when {
            tint.isSpecified -> tint
            style == CapButtonStyle.Primary -> colors.onAction
            style == CapButtonStyle.Destructive -> colors.canvas
            else -> LocalContentColor.current
        }
    Box(
        modifier =
            modifier
                .defaultMinSize(minWidth = CapTheme.touchTarget, minHeight = CapTheme.touchTarget)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (style != CapButtonStyle.Plain) {
            Box(
                Modifier.size(40.dp)
                    .background(container, CircleShape)
                    .switchedOff(!enabled, CircleShape)
            )
        }
        Icon(
            painter = painterResource(icon),
            contentDescription = label,
            modifier = Modifier.size(24.dp),
            tint = if (enabled) glyph else colors.onCanvasSecondary.copy(alpha = 0.5f),
        )
    }
}

// A fill means the button works. Switched off it keeps its outline and a label that can be read.
@Composable
private fun Modifier.switchedOff(off: Boolean, shape: Shape): Modifier =
    if (off) border(CapTheme.hairline, CapTheme.colors.hairline, shape) else this

@Composable
fun CapSpinner(modifier: Modifier = Modifier, size: Dp = 20.dp) {
    CircularProgressIndicator(
        modifier = modifier.size(size).clearAndSetSemantics {},
        color = LocalContentColor.current,
        trackColor = Color.Transparent,
        strokeWidth = 2.dp,
    )
}
