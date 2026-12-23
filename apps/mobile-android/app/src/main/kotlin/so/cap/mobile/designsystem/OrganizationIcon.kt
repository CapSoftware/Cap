package so.cap.mobile.designsystem

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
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
    val shape = RoundedCornerShape(size * 0.28f)
    val request =
        SafeUrl.media(iconUrl, environment)?.let { url ->
            RemoteImageRequest(
                url = url,
                maxPixelSize = with(density) { size.toPx() }.roundToInt(),
            )
        }
    RemoteImage(
        request = request,
        modifier = modifier.size(size).clip(shape).pictureEdge(shape).clearAndSetSemantics {},
    ) {
        Box(
            modifier = Modifier.background(CapTheme.colors.quietFill),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = name.firstCharacter().uppercase(),
                color = CapTheme.colors.onCanvas,
                style =
                    CapType.label.copy(
                        fontSize = with(density) { (size * 0.46f).toSp() },
                        lineHeight = TextUnit.Unspecified,
                    ),
            )
        }
    }
}
