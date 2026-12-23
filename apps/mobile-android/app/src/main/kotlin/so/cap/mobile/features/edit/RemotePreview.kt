package so.cap.mobile.features.edit

import android.content.Context
import android.graphics.Bitmap
import android.media.MediaExtractor
import android.media.MediaFormat
import android.net.ConnectivityManager
import androidx.annotation.OptIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import java.io.File
import java.io.IOException
import java.util.concurrent.Executors
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.FilmstripPlan
import so.cap.mobile.features.cap.FailedDecoderTracker
import so.cap.mobile.features.studio.FilmFrames
import so.cap.mobile.features.studio.FilmSound
import so.cap.mobile.features.studio.FrameDecoder
import so.cap.mobile.features.studio.FrameSampler

/**
 * The picture of a video that is still on the server. A resting or scrubbed picture is a frame read
 * straight out of the downloaded bytes; the player only runs while the video plays. Under a moving
 * finger a frame that was read ahead around the hand comes first, or else one from the film, and
 * the exact one follows as soon as it is decoded.
 */
@OptIn(UnstableApi::class)
class RemotePreview(
    private val context: Context,
    client: OkHttpClient,
    url: String,
    private val name: String,
    private var duration: Double,
    private val listener: PreviewListener,
) : PreviewPlayback {
    /** The picture while nothing plays, and until the player's first one is on screen. */
    var still: ImageBitmap? by mutableStateOf(null)
        private set

    /** The first picture there was. The film shows it until it has its own. */
    var opening: ImageBitmap? by mutableStateOf(null)
        private set

    var aspect by mutableFloatStateOf(16f / 9f)
        private set

    var film: FilmFrames? by mutableStateOf(null)
        private set

    /** Larger pictures, close together, of the few seconds on either side of the hand. */
    private var close: FilmFrames? = null

    var sound: FilmSound? by mutableStateOf(null)
        private set

    var player: ExoPlayer? by mutableStateOf(null)
        private set

    private class Request(val source: Double, val moving: Boolean)

    private class Shape(val width: Int, val height: Int, val length: Double?) {
        fun sampler(longEdge: Int): FrameSampler {
            val scale = (longEdge.toFloat() / maxOf(width, height)).coerceAtMost(1f)
            return FrameSampler(
                (width * scale).roundToInt().coerceAtLeast(1),
                (height * scale).roundToInt().coerceAtLeast(1),
            )
        }
    }

    private val video = RemoteVideo(client, url, context.cacheDir.resolve(DIRECTORY))
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val requests = Channel<Request>(Channel.CONFLATED)
    private var latest: Request? = null
    private var stillAt = Double.NaN
    private var timeline = EditTimeline(duration)
    private var output = 0.0
    private var loaded: EditTimeline? = null
    private var ticker: Job? = null
    private var playing = false

    init {
        scope.launch { readFrames() }
    }

    private suspend fun readFrames() {
        val thread = Executors.newSingleThreadExecutor { Thread(it, "edit-picture") }
        val reading = thread.asCoroutineDispatcher()
        var decoder: FrameDecoder? = null
        try {
            var shape: Shape? = null
            var quick: FrameSampler? = null
            var sharp: FrameSampler? = null
            var group = Long.MIN_VALUE
            for (request in requests) {
                val open =
                    decoder
                        ?: withContext(reading) { FrameDecoder.open(video.source, spare = false) }
                            .also { decoder = it }
                if (open == null) {
                    listener.previewFailed()
                    continue
                }
                if (shape == null) {
                    shape = withContext(reading) { shape() } ?: continue
                    aspect = shape.width.toFloat() / shape.height
                    quick = shape.sampler(MOVING_EDGE)
                    sharp = shape.sampler(SHARP_EDGE)
                    shape.length?.let {
                        duration = it
                        listener.previewMeasured(it)
                    }
                }
                val time = (request.source * MICROS).roundToLong().coerceAtLeast(0)
                val small = checkNotNull(quick)
                try {
                    val next = withContext(reading) { open.group(time) }
                    if (next != group) {
                        group = next
                        val start = next / MICROS.toDouble()
                        if (isCloser(start)) {
                            withContext(reading) { open.follow(next, small) }
                                ?.let { show(it, start) }
                        }
                    }
                    val large = checkNotNull(sharp)
                    val rests = !request.moving
                    var isSharp = false
                    if (request === latest) {
                        val sampler = if (rests) large else small
                        withContext(reading) { open.follow(time, sampler) }
                            ?.let {
                                val at = open.position / MICROS.toDouble()
                                if (rests || isCloser(at)) show(it, at)
                                isSharp = rests
                            }
                    }
                    listener.previewShown()
                    if (film == null) startFilm(shape)
                    if (rests && !isSharp && request === latest) {
                        var picture: Bitmap? = null
                        withContext(reading) {
                            open.read(longArrayOf(time), 0, large, { request === latest }) { _, it
                                ->
                                picture = it
                            }
                        }
                        picture?.let { if (request === latest) show(it, request.source) }
                    }
                } catch (_: IllegalStateException) {
                    withContext(reading) { open.close() }
                    decoder = null
                } catch (_: IOException) {
                    listener.previewFailed()
                }
            }
        } finally {
            thread.execute { decoder?.close() }
            thread.shutdown()
        }
    }

    private fun shape(): Shape? {
        val extractor = MediaExtractor()
        return try {
            video.source(extractor)
            val tracks = (0 until extractor.trackCount).map(extractor::getTrackFormat)
            val length =
                tracks
                    .filter { it.containsKey(MediaFormat.KEY_DURATION) }
                    .maxOfOrNull { it.getLong(MediaFormat.KEY_DURATION) / MICROS.toDouble() }
                    ?.takeIf { it > 0 }
            tracks
                .firstOrNull { it.getString(MediaFormat.KEY_MIME)?.startsWith("video/") == true }
                ?.let { format ->
                    val width = format.getInteger(MediaFormat.KEY_WIDTH)
                    val height = format.getInteger(MediaFormat.KEY_HEIGHT)
                    val turned =
                        format.containsKey(MediaFormat.KEY_ROTATION) &&
                            format.getInteger(MediaFormat.KEY_ROTATION) % 180 != 0
                    if (turned) Shape(height, width, length) else Shape(width, height, length)
                }
        } catch (_: IOException) {
            null
        } finally {
            extractor.release()
        }
    }

    private fun show(picture: Bitmap, source: Double) {
        if (playing) return
        still = picture.asImageBitmap()
        if (opening == null) opening = still
        stillAt = source
    }

    /** The film waits for the first picture, so nothing else is asked for before it is there. */
    private suspend fun startFilm(shape: Shape) {
        val height = (FILM_DP * context.resources.displayMetrics.density).roundToInt()
        val width = (height * shape.width.toFloat() / shape.height).roundToInt().coerceAtLeast(1)
        val folder = context.cacheDir.resolve(DIRECTORY)
        val kept = "$name-${(duration * 1000).roundToLong()}"
        withContext(Dispatchers.IO) {
            folder
                .listFiles { file -> file.name.startsWith("$name-") && !file.name.startsWith(kept) }
                ?.forEach(File::delete)
            val metered =
                context.getSystemService(ConnectivityManager::class.java)?.isActiveNetworkMetered
            video.fill(if (metered == false) FILL_LIMIT else METERED_FILL_LIMIT)
        }
        film =
            FilmFrames(
                video.source,
                folder.resolve("$kept.film"),
                duration,
                width,
                height,
                scope,
            )
        val ahead = shape.sampler(CLOSE_EDGE)
        close =
            FilmFrames(
                video.source,
                folder.resolve("$kept.close"),
                duration,
                ahead.width,
                ahead.height,
                scope,
            )
        latest?.let { readAhead(it.source) }
        sound = FilmSound(video.source, folder.resolve("$kept.sound"), scope)
        prepare()
    }

    private fun ask(source: Double, moving: Boolean) {
        val request = Request(source, moving)
        latest = request
        standIn(source, if (moving) FAR else 0)
        readAhead(source)
        requests.trySend(request)
    }

    /** What is already there for [source], if it is nearer than the picture on show. */
    private fun standIn(source: Double, reach: Int) {
        if (still == null) return
        val last = (source * FilmstripPlan.SLOTS_PER_SECOND).toInt()
        fun FilmFrames?.before(slots: Int) =
            (last downTo maxOf(0, last - slots)).firstOrNull { this?.exact(it) != null }
        val near = close.before(2 * CLOSE_STEP)
        val slot = near ?: film.before(reach) ?: return
        val picture = (if (near != null) close else film)?.exact(slot)?.image ?: return
        val time = FilmstripPlan.time(slot)
        if (!isCloser(time) || playing) return
        still = picture
        stillAt = time
    }

    /** Never true for a picture of what is still to come, which would give a later scene away. */
    private fun isCloser(time: Double): Boolean {
        val wanted = latest?.source ?: return true
        if (stillAt.isNaN()) return true
        return time <= wanted + AHEAD && abs(time - wanted) < abs(stillAt - wanted)
    }

    private fun readAhead(source: Double) {
        val around = EditRange(maxOf(0.0, source - AROUND), source + AROUND)
        close?.look(FilmFrames.View(listOf(around), CLOSE_STEP, emptyList(), busy = false))
    }

    override fun show(timeline: EditTimeline, output: Double) {
        this.timeline = timeline
        this.output = output
        if (player != null) prepare()
        if (!playing) ask(timeline.sourceTime(output), moving = false)
    }

    override fun seek(output: Double, exact: Boolean) {
        this.output = output
        if (playing) startAt(output) else ask(timeline.sourceTime(output), moving = !exact)
    }

    override fun seekSource(time: Double, exact: Boolean) = ask(time, moving = !exact)

    override fun play() {
        prepare()
        startAt(output)
        playing = true
        player?.play()
    }

    override fun pause() {
        val player = player ?: return
        player.pause()
        output = position
        playing = false
        ask(timeline.sourceTime(output), moving = false)
    }

    private val position: Double
        get() {
            val player = player ?: return output
            return timeline.outputStarts.getOrElse(player.currentMediaItemIndex) { 0.0 } +
                player.currentPosition / 1000.0
        }

    private fun startAt(output: Double) {
        val (clip, offset) = timeline.locate(output) ?: return
        player?.seekTo(clip, millis(offset))
    }

    private fun prepare() {
        val player = player ?: newPlayer().also { player = it }
        if (loaded === timeline) return
        loaded = timeline
        val (clip, offset) = timeline.locate(output) ?: return
        player.setMediaItems(
            timeline.clips.map { range ->
                MediaItem.Builder()
                    .setUri(VIDEO)
                    .setClippingConfiguration(
                        MediaItem.ClippingConfiguration.Builder()
                            .setStartPositionMs(millis(range.start))
                            .setEndPositionMs(
                                if (range.end >= timeline.sourceDuration) C.TIME_END_OF_SOURCE
                                else millis(range.end)
                            )
                            .build()
                    )
                    .build()
            },
            clip,
            millis(offset),
        )
        player.prepare()
    }

    private fun newPlayer(): ExoPlayer {
        val failed = FailedDecoderTracker()
        val renderers =
            DefaultRenderersFactory(context).setEnableDecoderFallback(true).setMediaCodecSelector {
                mime,
                secure,
                tunnelling ->
                failed.filter(MediaCodecSelector.DEFAULT.getDecoderInfos(mime, secure, tunnelling))
            }
        val player =
            ExoPlayer.Builder(context, renderers)
                .setMediaSourceFactory(DefaultMediaSourceFactory(video.forPlayer))
                .build()
        player.setSeekParameters(SeekParameters.EXACT)
        player.addListener(
            object : Player.Listener {
                override fun onIsPlayingChanged(isPlaying: Boolean) {
                    ticker?.cancel()
                    if (isPlaying) ticker = scope.launch { report() }
                }

                override fun onPlaybackStateChanged(playbackState: Int) {
                    if (playbackState != Player.STATE_ENDED || !playing) return
                    playing = false
                    player.playWhenReady = false
                    listener.ended()
                }

                override fun onPlayerError(error: PlaybackException) {
                    val decoding =
                        error.errorCode == PlaybackException.ERROR_CODE_DECODING_FAILED &&
                            failed.excludeFailedDecoder(error)
                    if (decoding) {
                        player.prepare()
                        return
                    }
                    loaded = null
                    if (!playing) return
                    playing = false
                    listener.previewFailed()
                }
            }
        )
        return player
    }

    private suspend fun report() {
        while (scope.isActive) {
            delay(TICK_MILLIS)
            still = null
            stillAt = Double.NaN
            listener.played(position)
        }
    }

    fun release() {
        scope.cancel()
        requests.close()
        player?.release()
        video.close()
    }

    companion object {
        const val DIRECTORY = "edit"
        private const val VIDEO = "cap:video"
        private const val MICROS = 1_000_000
        private const val TICK_MILLIS = 33L
        private const val FILM_DP = 56
        private const val MOVING_EDGE = 800
        private const val SHARP_EDGE = 1440
        private const val CLOSE_EDGE = 480
        private const val CLOSE_STEP = FilmstripPlan.SLOTS_PER_SECOND / 8
        private const val FAR = 2 * FilmstripPlan.SLOTS_PER_SECOND
        private const val AROUND = 2.0
        private const val AHEAD = 0.05
        private const val FILL_LIMIT = 96L shl 20
        private const val METERED_FILL_LIMIT = 24L shl 20

        private fun millis(seconds: Double): Long = (seconds * 1000).roundToLong()
    }
}
