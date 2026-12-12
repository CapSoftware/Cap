package so.cap.mobile.designsystem

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.SafeUrl

@Composable
fun OrganizationIcon(
    name: String,
    iconUrl: String?,
    modifier: Modifier = Modifier,
    size: Dp = 28.dp,
) {
    val environment = LocalCapEnvironment.current
    val density = LocalDensity.current
    val request =
        SafeUrl.media(iconUrl, environment)?.let { url ->
            RemoteImageRequest(
                url = url,
                maxPixelSize = with(density) { size.toPx() }.roundToInt(),
            )
        }
    val secondary = MaterialTheme.colorScheme.onSurfaceVariant
    RemoteImage(
        request = request,
        modifier =
            modifier.size(size).clip(RoundedCornerShape(size * 0.28f)).clearAndSetSemantics {},
    ) {
        Box(
            modifier = Modifier.background(secondary.copy(alpha = 0.18f)),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = name.firstCharacter().uppercase(),
                color = secondary,
                style =
                    TextStyle(
                        fontSize = with(density) { (size * 0.48f).toSp() },
                        fontWeight = FontWeight.SemiBold,
                    ),
            )
        }
    }
}
