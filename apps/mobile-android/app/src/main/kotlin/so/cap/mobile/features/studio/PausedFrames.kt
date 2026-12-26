package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import android.util.Log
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
import kotlin.math.roundToInt
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.EditTimeline
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.features.edit.CAMERA_HOLD_MILLIS
import so.cap.mobile.features.edit.EditorPreview
import so.cap.mobile.features.edit.PreviewPlayback

/**
 * The preview while nothing plays, decoded on its own rather than read back from the player's
 * surface. A frame the player renders while paused does not always reach the screen: on the
 * emulator it never does, and on phones the SurfaceView preview has been seen black with a panel
 * open.
 *
 * While a finger moves, [follow] shows the exact frame at a size that keeps up with it. Once it
 * rests, [show] replaces that with a sharp one.
 */
class PausedFrames(
    private val screen: File,
    private val camera: File?,
    private val recording: StudioRecording,
    private val longEdge: Int,
    scope: CoroutineScope,
    opening: OpeningPicture? = null,
) {
    var screenStill: StillFrame? by mutableStateOf(opening?.screen)
        private set

    var cameraFrame: ImageBitmap? by mutableStateOf(opening?.camera)
        private set

    /** False while the player's surface is still black, or on a frame it only passed. */
    var surfaceIsReady by mutableStateOf(false)
        private set

    private class Request(val source: Double, val moving: Boolean, val generation: Int)

    private val requests = Channel<Request>(Channel.CONFLATED)
    private var generation = 0

    init {
        scope.launch {
            val opening = async(Dispatchers.IO) { frameTimes(screen) }
            val sharp = withContext(Dispatchers.IO) { SharpFrames.open(screen) }
            val times = opening.await()
            var sharpCamera: SharpFrames? = null
            val quick = MovingFrames(screen, recording.screen, MOVING_LONG_EDGE)
            val quickCamera =
                recording.camera?.let { track ->
                    camera?.let { MovingFrames(it, track, MOVING_CAMERA_EDGE) }
                }
            try {
                for (request in requests) {
                    val cameraTime = recording.cameraTime(request.source)
                    if (request.moving) {
                        withContext(Dispatchers.IO) { quick.nearby(request.source) }
                            ?.let { if (request.generation == generation) screenStill = it }
                        withContext(Dispatchers.IO) { quick.at(request.source) }
                            ?.let { if (request.generation == generation) screenStill = it }
                        if (cameraTime == null) {
                            cameraFrame = null
                        } else {
                            withContext(Dispatchers.IO) { quickCamera?.at(cameraTime) }
                                ?.let {
                                    if (request.generation == generation) cameraFrame = it.drawn
                                }
                        }
                        continue
                    }
                    val screenImage =
                        withContext(Dispatchers.IO) {
                            val shown = times?.shownAt(request.source) ?: request.source
                            sharp?.at(shown, longEdge)?.let { StillFrame(it, shown) }
                        }
                    if (screenStill == null && request.generation == generation)
                        screenStill = screenImage
                    val cameraImage =
                        withContext(Dispatchers.IO) {
                            if (sharpCamera == null)
                                sharpCamera = camera?.let { SharpFrames.open(it) }
                            cameraTime?.let { sharpCamera?.at(it, longEdge)?.uploaded() }
                        }
                    if (screenImage == null) surfaceIsReady = true
                    if (request.generation != generation) continue
                    screenStill = screenImage
                    cameraFrame = cameraImage
                }
            } finally {
                withContext(NonCancellable + Dispatchers.IO) {
                    sharp?.release()
                    times?.close()
                    sharpCamera?.release()
                    quick.release()
                    quickCamera?.release()
                }
            }
        }
    }

    fun show(source: Double) {
        requests.trySend(Request(source, moving = false, generation))
    }

    fun follow(source: Double) {
        requests.trySend(Request(source, moving = true, generation))
    }

    /** Nothing asked for so far is shown any more. What is on show stays until it is hidden. */
    fun stop() {
        generation++
    }

    fun hideScreen() {
        surfaceIsReady = true
        screenStill = null
    }

    fun hideCamera() {
        cameraFrame = null
    }

    private fun frameTimes(file: File): FrameTimes? =
        try {
            FrameTimes.open(file)
        } catch (_: IOException) {
            null
        }

    private class MovingFrames(private val file: File, track: StudioTrack, longEdge: Int) {
        private val sampler =
            (longEdge.toFloat() / maxOf(track.width, track.height, 1)).coerceAtMost(1f).let {
                FrameSampler(
                    (track.width * it).roundToInt().coerceAtLeast(1),
                    (track.height * it).roundToInt().coerceAtLeast(1),
                )
            }
        private var decoder: FrameDecoder? = null
        private var failures = 0
        private var group = Long.MIN_VALUE

        /** Landing in another group of frames, its first one is there long before the exact one. */
        fun nearby(time: Double): StillFrame? = reading { decoder ->
            val next = decoder.group(micros(time))
            if (next == group) null
            else {
                group = next
                decoder.follow(next, sampler)
            }
        }

        fun at(time: Double): StillFrame? = reading { it.follow(micros(time), sampler) }

        private fun reading(read: (FrameDecoder) -> Bitmap?): StillFrame? = using { open ->
            read(open)?.let {
                failures = 0
                StillFrame(it.asImageBitmap(), open.position.toDouble() / MICROS)
            }
        }

        private fun <T> using(use: (FrameDecoder) -> T): T? {
            while (failures < MOST_FAILURES) {
                try {
                    val open =
                        decoder
                            ?: FrameDecoder.open(file, spare = failures > 0).also { decoder = it }
                    if (open != null) return use(open)
                    failures = MOST_FAILURES
                } catch (failure: IllegalStateException) {
                    Log.w(TAG, "The moving preview stopped", failure)
                    failures++
                    group = Long.MIN_VALUE
                    release()
                }
            }
            return null
        }

        fun release() {
            decoder?.close()
            decoder = null
        }

        private fun micros(time: Double) = (time * MICROS).roundToLong().coerceAtLeast(0)
    }

    private companion object {
        const val TAG = "PausedFrames"
        const val MICROS = 1_000_000
        const val MOST_FAILURES = 3
        const val MOVING_LONG_EDGE = 800
        const val MOVING_CAMERA_EDGE = 240
    }
}

/** The camera's own time for a moment of the screen, or null while it has no picture. */
internal fun StudioRecording.cameraTime(source: Double): Double? {
    val time = source - cameraOffset
    val end = cameraDuration?.plus(CAMERA_HOLD_MILLIS / 1000.0) ?: Double.MAX_VALUE
    return time.takeIf { it >= -CAMERA_HOLD_MILLIS / 1000.0 && it < end }?.coerceAtLeast(0.0)
}

/** Exact frames of a video, slow and as large as they are asked for. */
internal class SharpFrames(private val retriever: MediaMetadataRetriever, private val end: Double) {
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
        private const val MICROS = 1_000_000
        private const val LAST_FRAME = 0.05

        fun open(file: File): SharpFrames? {
            val retriever = MediaMetadataRetriever()
            return try {
                retriever.setDataSource(file.path)
                val millis =
                    retriever
                        .extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)
                        ?.toLongOrNull() ?: 0L
                SharpFrames(retriever, (millis / 1000.0 - LAST_FRAME).coerceAtLeast(0.0))
            } catch (_: RuntimeException) {
                retriever.release()
                null
            }
        }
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
 * Forwards the editor's playback calls to the player and keeps [frames] on the moment that is being
 * looked at. A moving finger only ever asks [frames]: the player seeks once it rests, so the two
 * never compete for the phone's decoder. When it plays, the stills stay until the player has drawn
 * over its last picture.
 */
class PausedPreview(private val live: EditorPreview, private val frames: PausedFrames) :
    PreviewPlayback {
    private var timeline: EditTimeline? = null

    init {
        live.onScreenDrawn = frames::hideScreen
        live.onCameraDrawn = frames::hideCamera
    }

    override fun show(timeline: EditTimeline, output: Double) {
        this.timeline = timeline
        live.show(timeline, output)
        if (!live.plays) frames.show(timeline.sourceTime(output))
    }

    override fun seek(output: Double, exact: Boolean) {
        val source = timeline?.sourceTime(output) ?: return
        if (exact) {
            live.seek(output, exact = true)
            if (!live.plays) frames.show(source)
        } else frames.follow(source)
    }

    override fun seekSource(time: Double, exact: Boolean) {
        if (exact) frames.show(time) else frames.follow(time)
    }

    override fun play() {
        frames.stop()
        live.play()
    }

    override fun pause() {
        live.pause()
        timeline?.let { frames.show(it.sourceTime(live.position)) }
    }
}
