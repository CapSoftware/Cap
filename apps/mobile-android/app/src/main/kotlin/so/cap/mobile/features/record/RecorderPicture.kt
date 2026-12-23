package so.cap.mobile.features.record

import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import androidx.compose.animation.Crossfade
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.dp
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.CapSummary
import so.cap.kit.RecordingUploads
import so.cap.mobile.designsystem.CapMotion

/** What the phone has to show for a recording, null until it has been looked for. */
internal class LocalPicture(val image: ImageBitmap?)

/** A frame of what was just recorded, read from the phone so it never waits for the server. */
@Composable
internal fun rememberRecordingPicture(
    recordings: RecordingUploads,
    jobId: String,
): State<LocalPicture?> =
    produceState<LocalPicture?>(null, recordings, jobId) {
        value =
            LocalPicture(
                withContext(Dispatchers.IO) { recordings.picture(jobId)?.let(::frame) }
                    ?.asImageBitmap()
            )
    }

private fun frame(file: File): Bitmap? {
    val reader = MediaMetadataRetriever()
    return try {
        reader.setDataSource(file.path)
        reader.getScaledFrameAtTime(
            -1,
            MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
            LONGEST_SIDE,
            LONGEST_SIDE,
        )
    } catch (_: RuntimeException) {
        null
    } finally {
        try {
            reader.release()
        } catch (_: IOException) {}
    }
}

private const val LONGEST_SIDE = 1080

@Composable
internal fun RecordingPicture(local: LocalPicture?, cap: CapSummary?, modifier: Modifier) {
    Box(modifier.background(Night)) {
        Crossfade(local, animationSpec = CapMotion.fade(), label = "recording-picture") { shown ->
            if (shown == null) return@Crossfade
            if (shown.image != null) {
                Image(shown.image, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            } else if (cap?.thumbnailUrl != null) {
                RecordingThumbnail(cap, 320.dp, Modifier.fillMaxSize()) {}
            }
        }
        Box(Modifier.fillMaxSize().background(BottomShade))
    }
}

private val Night = Brush.verticalGradient(listOf(Color(0xFF1C2331), Color(0xFF0D1017)))

private val BottomShade =
    Brush.verticalGradient(.62f to Color.Transparent, 1f to Color.Black.copy(alpha = .58f))
