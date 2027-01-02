package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp

@Composable
fun ScrimBadge(text: String, modifier: Modifier = Modifier, @DrawableRes icon: Int? = null) {
    val style = CapType.label.monospacedDigit()
    val iconSize = with(LocalDensity.current) { style.fontSize.toDp() }
    Row(
        modifier =
            modifier
                .background(CapColorTokens.Midnight.copy(alpha = 0.72f), RoundedCornerShape(7.dp))
                .padding(horizontal = 6.dp, vertical = 3.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) {
            Icon(
                painter = painterResource(icon),
                contentDescription = null,
                modifier = Modifier.size(iconSize),
                tint = Color.White,
            )
        }
        Text(text = text, color = Color.White, style = style)
    }
}
