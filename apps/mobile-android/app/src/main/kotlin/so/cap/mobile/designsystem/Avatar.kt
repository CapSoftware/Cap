package so.cap.mobile.designsystem

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.text.BreakIterator
import kotlin.math.roundToInt
import so.cap.kit.SafeUrl
import so.cap.mobile.R

@Composable
fun Avatar(name: String, imageUrl: String?, modifier: Modifier = Modifier, size: Dp = 36.dp) {
    val environment = LocalCapEnvironment.current
    val density = LocalDensity.current
    val request =
        SafeUrl.media(imageUrl, environment)?.let { url ->
            RemoteImageRequest(
                url = url,
                maxPixelSize = with(density) { size.toPx() }.roundToInt(),
            )
        }
    val initials = initials(name)
    val blue = CapTheme.colors.blue
    RemoteImage(
        request = request,
        modifier =
            modifier
                .size(size)
                .clip(CircleShape)
                .border(
                    0.5.dp,
                    MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f),
                    CircleShape,
                )
                .clearAndSetSemantics {},
    ) {
        Box(
            modifier =
                Modifier.background(
                    Brush.verticalGradient(listOf(lerp(blue, Color.White, 0.18f), blue))
                ),
            contentAlignment = Alignment.Center,
        ) {
            if (initials.isEmpty()) {
                Icon(
                    painter = painterResource(R.drawable.ic_person),
                    contentDescription = null,
                    modifier = Modifier.size(size * 0.55f),
                    tint = Color.White.copy(alpha = 0.9f),
                )
            } else {
                Text(
                    text = initials,
                    color = Color.White,
                    style =
                        TextStyle(
                            fontSize = with(density) { (size * 0.4f).toSp() },
                            fontWeight = FontWeight.SemiBold,
                        ),
                )
            }
        }
    }
}

internal fun initials(name: String): String =
    name
        .split(Regex("\\s+"))
        .filter { it.isNotEmpty() }
        .take(2)
        .joinToString("") { it.firstCharacter().uppercase() }

internal fun String.firstCharacter(): String {
    val characters = BreakIterator.getCharacterInstance()
    characters.setText(this)
    val end = characters.next()
    return if (end == BreakIterator.DONE) "" else substring(0, end)
}
