package so.cap.mobile.designsystem

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

@Composable
fun CapPrimaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    CapPrimaryButton(onClick = onClick, modifier = modifier, enabled = enabled) { Text(text) }
}

@Composable
fun CapPrimaryButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    height: Dp = 56.dp,
    content: @Composable RowScope.() -> Unit,
) {
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    val scale by
        animateFloatAsState(
            targetValue = if (pressed) CapMotion.PRESSED_SCALE else 1f,
            animationSpec = CapMotion.press(),
        )
    val colors = CapTheme.colors
    Button(
        onClick = onClick,
        modifier =
            modifier.defaultMinSize(minHeight = maxOf(height, CapTheme.touchTarget)).graphicsLayer {
                scaleX = scale
                scaleY = scale
            },
        enabled = enabled,
        shape = RoundedCornerShape(CapTheme.actionRadius),
        colors =
            ButtonDefaults.buttonColors(
                containerColor = colors.action,
                contentColor = colors.onAction,
                disabledContainerColor = colors.panel,
                disabledContentColor = colors.onCanvasSecondary,
            ),
        contentPadding = PaddingValues(horizontal = CapTheme.spacing, vertical = 8.dp),
        interactionSource = interactionSource,
    ) {
        ProvideTextStyle(CapType.control) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
                content = content,
            )
        }
    }
}

@Composable
fun CapSecondaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    CapSecondaryButton(onClick = onClick, modifier = modifier, enabled = enabled) { Text(text) }
}

@Composable
fun CapSecondaryButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    height: Dp = 56.dp,
    content: @Composable RowScope.() -> Unit,
) {
    val outline = MaterialTheme.colorScheme.outline
    OutlinedButton(
        onClick = onClick,
        modifier = modifier.defaultMinSize(minHeight = maxOf(height, CapTheme.touchTarget)),
        enabled = enabled,
        shape = RoundedCornerShape(CapTheme.controlRadius),
        colors =
            ButtonDefaults.outlinedButtonColors(
                contentColor = MaterialTheme.colorScheme.onSurface,
                disabledContentColor = CapTheme.colors.onCanvasSecondary,
            ),
        border =
            BorderStroke(CapTheme.hairline, if (enabled) outline else CapTheme.colors.hairline),
        contentPadding = PaddingValues(horizontal = CapTheme.spacing, vertical = 8.dp),
    ) {
        ProvideTextStyle(CapType.control) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
                content = content,
            )
        }
    }
}

@Composable
fun InkButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    CapPrimaryButton(
        onClick = onClick,
        modifier = modifier.fillMaxWidth(),
        enabled = enabled,
        height = 52.dp,
        content = content,
    )
}

@Composable
fun TonalButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    CapSecondaryButton(
        onClick = onClick,
        modifier = modifier,
        enabled = enabled,
        height = 48.dp,
        content = content,
    )
}

@Composable
fun ProviderButton(
    title: String,
    isLoading: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    icon: @Composable () -> Unit,
) {
    val loadingLabel = stringResource(R.string.button_loading_label, title)
    TonalButton(
        onClick = onClick,
        modifier = modifier.fillMaxWidth().defaultMinSize(minHeight = 56.dp),
        enabled = enabled,
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (isLoading) {
                CircularProgressIndicator(
                    modifier = Modifier.size(20.dp).clearAndSetSemantics {},
                    color = LocalContentColor.current,
                    strokeWidth = 2.dp,
                )
            } else {
                icon()
            }
            Text(
                text = title,
                modifier =
                    if (isLoading) Modifier.semantics { contentDescription = loadingLabel }
                    else Modifier,
                style = CapType.control,
            )
        }
    }
}
