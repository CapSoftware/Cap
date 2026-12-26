package so.cap.mobile.features.auth

import androidx.compose.animation.Crossfade
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPressIndication
import so.cap.mobile.designsystem.CapSpinner
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capIconSize

/**
 * Google allows its mark on three fills only, never on a colour, so this button brings its own
 * instead of Cap's blue. See developers.google.com/identity/branding-guidelines.
 */
private enum class GoogleFill(val fill: Color, val stroke: Color?, val label: Color) {
    Light(Color.White, Color(0xFF747775), Color(0xFF1F1F1F)),
    Dark(Color(0xFF131314), Color(0xFF8E918F), Color(0xFFE3E3E3)),
    Neutral(Color(0xFFF2F2F2), null, Color(0xFF1F1F1F)),
}

@Composable
internal fun GoogleButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    leading: Boolean = false,
    size: CapButtonSize = CapButtonSize.Large,
    enabled: Boolean = true,
    busy: Int? = null,
) {
    val look =
        when {
            leading && CapTheme.isDark -> GoogleFill.Light
            leading || CapTheme.isDark -> GoogleFill.Dark
            else -> GoogleFill.Neutral
        }
    val shape = RoundedCornerShape(size.radius)
    val markSize = capIconSize(20.dp)
    val mark = Modifier.size(markSize)
    val focus = CapTheme.colors.focus
    val press = remember(focus) { CapPressIndication(focus, pressedAlpha = 1f) }
    CompositionLocalProvider(LocalContentColor provides look.label) {
        Row(
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = size.height)
                .clickable(
                    interactionSource = null,
                    indication = press,
                    enabled = enabled && busy == null,
                    role = Role.Button,
                    onClick = onClick,
                )
                .background(look.fill, shape)
                .then(look.stroke?.let { Modifier.border(1.dp, it, shape) } ?: Modifier)
                .padding(horizontal = size.inset, vertical = 10.dp)
                .alpha(if (enabled) 1f else 0.5f),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Crossfade(busy != null, mark, CapMotion.fade(), label = "google mark") { spins ->
                if (spins) CapSpinner(size = markSize)
                else Image(painterResource(R.drawable.ic_google), null, mark)
            }
            Text(
                stringResource(busy ?: R.string.sign_in_google),
                Modifier.weight(1f),
                style = CapType.control,
                textAlign = TextAlign.Center,
                autoSize = if (size == CapButtonSize.Medium) CapType.control.toFit() else null,
                maxLines = if (size == CapButtonSize.Medium) 1 else Int.MAX_VALUE,
            )
            Spacer(mark)
        }
    }
}
