package so.cap.mobile.features.settings

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.text.format.DateFormat
import androidx.compose.animation.Crossfade
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.media.ScreenSize
import so.cap.mobile.app.StoredPicture
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest

/** What a recording would show: the newest picture on this phone, the newest Cap, or the time. */
class PreviewPicture(val local: StoredPicture?, val cap: CapSummary?)

@Composable
internal fun PreviewScreen(
    picture: PreviewPicture?,
    modifier: Modifier = Modifier,
) {
    Box(modifier.background(ScreenInk), contentAlignment = Alignment.TopCenter) {
        when {
            picture == null -> Unit
            picture.local != null -> LocalScreen(picture.local)
            else -> CapScreenPicture(picture.cap)
        }
    }
}

@Composable
private fun LocalScreen(picture: StoredPicture) {
    val image by rememberPhonePicture(picture, SCREEN_PIXELS)
    Crossfade(image, animationSpec = CapMotion.fade(), label = "preview-screen") {
        if (it != null)
            Image(
                it,
                null,
                Modifier.fillMaxSize(),
                contentScale = ContentScale.Crop,
                alignment = if (picture.isPage) Alignment.TopCenter else Alignment.Center,
            )
    }
}

/** A long screenshot shows its beginning, which is what was on the screen. */
private val StoredPicture.isPage: Boolean
    get() = width < height * LONG_SCREENSHOT

/** The screen turned the way [picture] lies, so that one fills the other. */
internal fun ScreenSize.turnedLike(picture: StoredPicture?): ScreenSize =
    if (picture == null || (picture.width > picture.height) == (width > height)) this
    else ScreenSize(height, width)

@Composable
private fun CapScreenPicture(cap: CapSummary?) {
    val environment = LocalCapEnvironment.current
    var failed by remember(cap?.id) { mutableStateOf(false) }
    val url = cap?.let { SafeUrl.media(it.thumbnailUrl, environment) }
    if (cap == null || url == null || failed) {
        ClockScreen()
        return
    }
    RemoteImage(
        RemoteImageRequest(
            url = url,
            cacheKey =
                cap.thumbnailCacheKey ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}",
            maxPixelSize = CAP_PIXELS,
        ),
        Modifier.fillMaxSize(),
        onError = { failed = true },
    ) {}
}

@Composable
private fun ClockScreen() {
    val context = LocalContext.current
    val locale = LocalConfiguration.current.locales[0]
    var now by remember { mutableStateOf(LocalDateTime.now()) }
    DisposableEffect(context) {
        val minutes =
            object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    now = LocalDateTime.now()
                }
            }
        ContextCompat.registerReceiver(
            context,
            minutes,
            IntentFilter(Intent.ACTION_TIME_TICK),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        onDispose { context.unregisterReceiver(minutes) }
    }
    val time = if (DateFormat.is24HourFormat(context)) "H:mm" else "h:mm"
    val date = DateFormat.getBestDateTimePattern(locale, "EEEdMMMM")
    Column(
        Modifier.fillMaxWidth().fillMaxHeight(0.66f),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            DateTimeFormatter.ofPattern(date, locale).format(now),
            style = CapType.caption.drawnAt(11.dp),
            color = Color.White.copy(alpha = 0.8f),
            maxLines = 1,
        )
        Text(
            DateTimeFormatter.ofPattern(time, locale).format(now),
            style = CapType.metric.drawnAt(38.dp),
            color = Color.White,
            maxLines = 1,
        )
    }
}

// Lettering inside the small phone is part of the picture, so it doesn't grow with the text size.
@Composable
private fun TextStyle.drawnAt(size: Dp): TextStyle =
    copy(
        fontSize = with(LocalDensity.current) { size.toSp() },
        lineHeight = TextUnit.Unspecified,
    )

private val ScreenInk = Color(0xFF081A3D)
private const val SCREEN_PIXELS = 480
private const val CAP_PIXELS = 1_280
private const val LONG_SCREENSHOT = 0.4f
