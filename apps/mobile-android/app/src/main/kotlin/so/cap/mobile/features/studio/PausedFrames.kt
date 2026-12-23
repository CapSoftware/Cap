package so.cap.mobile.features.studio

import android.media.MediaMetadataRetriever
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import java.io.File
import java.io.IOException
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.EditTimeline
import so.cap.mobile.features.edit.CAMERA_HOLD_MILLIS
import so.cap.mobile.features.edit.EditorPreview
import so.cap.mobile.features.edit.PreviewPlayback

/**
 * The paused preview, decoded on its own rather than read back from the player's surface. A frame
 * the player renders while paused does not always reach the screen: on the emulator it never does,
 * and on phones the SurfaceView preview has been seen black with a panel open. A still decoded the
 * way the filmstrip decodes its thumbnails is drawn over the surface whenever playback stops.
 */
class PausedFrames(
    private val screen: File,
    private val camera: File?,
    private val cameraOffset: Double,
    private val cameraDuration: Double?,
    private val longEdge: Int,
    scope: CoroutineScope,
) {
    var screenStill: StillFrame? by mutableStateOf(null)
        private set

    var cameraFrame: ImageBitmap? by mutableStateOf(null)
        private set

    private class Request(val source: Double, val generation: Int)

    private val requests = Channel<Request>(Channel.CONFLATED)
    private var generation = 0

    init {
        scope.launch {
            val screenFrames = withContext(Dispatchers.IO) { Frames.open(screen) }
            val times = withContext(Dispatchers.IO) { frameTimes(screen) }
            val cameraFrames = camera?.let { withContext(Dispatchers.IO) { Frames.open(it) } }
            try {
                for (request in requests) {
                    val cameraTime = cameraTime(request.source)
                    val (screenImage, cameraImage) =
                        withContext(Dispatchers.IO) {
                            val shown = times?.shownAt(request.source) ?: request.source
                            screenFrames?.at(shown, longEdge)?.let { StillFrame(it, shown) } to
                                cameraTime?.let { cameraFrames?.at(it, longEdge) }
                        }
                    if (request.generation != generation) continue
                    screenStill = screenImage
                    cameraFrame = cameraImage
                }
            } finally {
                withContext(NonCancellable + Dispatchers.IO) {
                    screenFrames?.release()
                    times?.close()
                    cameraFrames?.release()
                }
            }
        }
    }

    fun show(source: Double) {
        requests.trySend(Request(source, generation))
    }

    fun hide() {
        generation++
        screenStill = null
        cameraFrame = null
    }

    private fun frameTimes(file: File): FrameTimes? =
        try {
            FrameTimes.open(file)
        } catch (_: IOException) {
            null
        }

    private fun cameraTime(source: Double): Double? {
        val time = source - cameraOffset
        val end = cameraDuration ?: Double.MAX_VALUE
        return time.takeIf { it >= -CAMERA_HOLD_MILLIS / 1000.0 && it < end }?.coerceAtLeast(0.0)
    }

    private class Frames(private val retriever: MediaMetadataRetriever, private val end: Double) {
        fun at(time: Double, longEdge: Int): ImageBitmap? =
            retriever
                .getScaledFrameAtTime(
                    (time.coerceIn(0.0, end) * MICROS).roundToLong(),
                    MediaMetadataRetriever.OPTION_CLOSEST,
                    longEdge,
                    longEdge,
                )
                ?.asImageBitmap()

        fun release() = retriever.release()

        companion object {
            fun open(file: File): Frames? {
                val retriever = MediaMetadataRetriever()
                return try {
                    retriever.setDataSource(file.path)
                    val millis =
                        retriever
                            .extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)
                            ?.toLongOrNull() ?: 0L
                    Frames(retriever, (millis / 1000.0 - LAST_FRAME).coerceAtLeast(0.0))
                } catch (_: RuntimeException) {
                    retriever.release()
                    null
                }
            }
        }
    }

    private companion object {
        const val MICROS = 1_000_000
        const val LAST_FRAME = 0.05
    }
}

@Composable
fun PausedStill(frame: ImageBitmap?, modifier: Modifier = Modifier) {
    if (frame == null) return
    Image(
        bitmap = frame,
        contentDescription = null,
        modifier = modifier.fillMaxSize(),
        contentScale = ContentScale.Crop,
    )
}

/**
 * Forwards the editor's playback calls to the player and keeps [frames] on the frame the player is
 * paused on. Scrubbing and trim drags ask for inexact seeks, and those show the live surface so the
 * picture keeps up with the finger; the still returns once the seek settles.
 */
class PausedPreview(private val live: EditorPreview, private val frames: PausedFrames) :
    PreviewPlayback {
    private var timeline: EditTimeline? = null

    override fun show(timeline: EditTimeline, output: Double) {
        this.timeline = timeline
        live.show(timeline, output)
        frames.show(timeline.sourceTime(output))
    }

    override fun seek(output: Double, exact: Boolean) {
        live.seek(output, exact)
        val source = timeline?.sourceTime(output) ?: return
        if (exact) frames.show(source) else frames.hide()
    }

    override fun seekSource(time: Double, exact: Boolean) {
        live.seekSource(time, exact)
        if (exact) frames.show(time) else frames.hide()
    }

    override fun play() {
        frames.hide()
        live.play()
    }

    override fun pause() {
        live.pause()
        timeline?.let { frames.show(it.sourceTime(live.position)) }
    }
}
