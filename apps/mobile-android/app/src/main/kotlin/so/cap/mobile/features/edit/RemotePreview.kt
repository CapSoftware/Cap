package so.cap.mobile.features.edit

import android.content.Context
import android.graphics.Bitmap
import android.media.MediaExtractor
import android.media.MediaFormat
import android.net.ConnectivityManager
import android.os.SystemClock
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
import so.cap.kit.EditTimeline
import so.cap.kit.RemoteBytes
import so.cap.mobile.features.cap.FailedDecoderTracker
import so.cap.mobile.features.studio.FilmFrames
import so.cap.mobile.features.studio.FilmSound
import so.cap.mobile.features.studio.FrameDecoder
import so.cap.mobile.features.studio.FrameSampler

/**
 * The picture of a video that is still on the server. A resting or scrubbed picture is a frame read
 * straight out of the downloaded bytes; the player only runs while the video plays. Under a moving
 * finger the frames passed on the way to the exact one are shown too, so the picture keeps moving
 * even where a phone needs a while to reach it.
 */
@OptIn(UnstableApi::class)
class RemotePreview(
    private val context: Context,
    client: OkHttpClient,
    url: String,
    private val name: String,
    private var duration: Double,
    private val listener: PreviewListener,
    findKept: () -> RemoteBytes.Kept? = { null },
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

    var sound: FilmSound? by mutableStateOf(null)
        private set

    var player: ExoPlayer? by mutableStateOf(null)
        private set

    /** Pictures around the hand, read while it rests so that a drag has one for every frame. */
    private var scrub: ScrubPictures? = null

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

    private val files = EditFiles(context.cacheDir)
    private val video = RemoteVideo(client, url, files.folder, findKept)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val requests = Channel<Request>(Channel.CONFLATED)
    private val drags = Channel<Request>(Channel.CONFLATED)
    @Volatile private var latest: Request? = null
    @Volatile private var stillAt = Double.NaN
    private var timeline = EditTimeline(duration)
    private var output = 0.0
    private var loaded: EditTimeline? = null
    private var ticker: Job? = null
    private var playing = false

    init {
        scope.launch { readFrames() }
        scope.launch { standIn() }
    }

    private suspend fun readFrames() {
        val thread = Executors.newSingleThreadExecutor { Thread(it, "edit-picture") }
        val reading = thread.asCoroutineDispatcher()
        var decoder: FrameDecoder? = null
        var failures = 0
        try {
            var shape: Shape? = null
            var quick: FrameSampler? = null
            var sharp: FrameSampler? = null
            for (request in requests) {
                if (request.moving && scrub?.covers(request.source) == true) continue
                val open =
                    decoder
                        ?: withContext(reading) {
                                FrameDecoder.open(video.source, spare = failures > 0)
                            }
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
                try {
                    val rests = !request.moving
                    var isSharp = false
                    while (request === latest) {
                        val since = SystemClock.uptimeMillis()
                        var isOnTheWay = false
                        // The first picture is a small one, because it is there sooner.
                        val sampler = checkNotNull(if (rests && still != null) sharp else quick)
                        val picture =
                            withContext(reading) {
                                open.follow(time, sampler) { passed ->
                                    isOnTheWay =
                                        (request.moving || still == null) &&
                                            SystemClock.uptimeMillis() - since >= PATIENCE_MILLIS &&
                                            isCloser(passed / MICROS.toDouble())
                                    isOnTheWay
                                }
                            } ?: break
                        isSharp = sampler === sharp
                        val at = open.position / MICROS.toDouble()
                        val isWanted = rests && !isOnTheWay && request === latest
                        if (isWanted || isCloser(at)) show(picture, at)
                    }
                    failures = 0
                    listener.previewShown()
                    if (film == null && (still != null || playing)) startFilm(shape)
                    if (rests && !isSharp && request === latest) {
                        var picture: Bitmap? = null
                        withContext(reading) {
                            open.read(
                                longArrayOf(time),
                                0,
                                checkNotNull(sharp),
                                { request === latest },
                            ) { _, it ->
                                picture = it
                            }
                        }
                        picture?.let { if (request === latest) show(it, request.source) }
                    }
                    if (rests && request === latest) scrub?.restAt(request.source)
                } catch (_: IllegalStateException) {
                    withContext(reading) { open.close() }
                    decoder = null
                    failures++
                    if (failures == MOST_FAILURES) {
                        failures = 0
                        listener.previewFailed()
                    } else if (request === latest) {
                        requests.trySend(request)
                    }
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
        withContext(Dispatchers.IO) {
            files.opened(name, duration)
            val metered =
                context.getSystemService(ConnectivityManager::class.java)?.isActiveNetworkMetered
            video.fill(if (metered == false) FILL_LIMIT else METERED_FILL_LIMIT)
        }
        film =
            FilmFrames(
                video.source,
                files.file(name, duration, EditFiles.Kind.Film),
                duration,
                width,
                height,
                scope,
            )
        val large = shape.sampler(MOVING_EDGE)
        scrub =
            ScrubPictures(
                video.source,
                files.file(name, duration, EditFiles.Kind.Scrub),
                duration,
                large.width,
                large.height,
                scope,
            )
        sound = FilmSound(video.source, files.file(name, duration, EditFiles.Kind.Sound), scope)
        prepare()
    }

    private fun ask(source: Double, moving: Boolean) {
        val request = Request(source, moving)
        latest = request
        if (moving) {
            scrub?.move()
            drags.trySend(request)
        }
        requests.trySend(request)
    }

    /** Under a moving finger, the nearest picture that was read earlier. */
    private suspend fun standIn() {
        val thread = Executors.newSingleThreadExecutor { Thread(it, "edit-stand-in") }
        val reading = thread.asCoroutineDispatcher()
        try {
            for (request in drags) {
                val pictures = scrub ?: continue
                if (still == null || request !== latest) continue
                val time = pictures.best(request.source, stillAt) ?: continue
                if (!isCloser(time)) continue
                val picture = withContext(reading) { pictures.picture(time) } ?: continue
                if (latest?.moving != true || !isCloser(time)) continue
                show(picture, time)
                pictures.shown()
            }
        } finally {
            thread.shutdown()
        }
    }

    /** False for a picture past the hand, unless the hand is on its way back from further on. */
    private fun isCloser(time: Double): Boolean {
        val wanted = latest?.source ?: return true
        if (stillAt.isNaN()) return true
        return abs(time - wanted) < abs(stillAt - wanted) &&
            (time <= wanted + AHEAD || time < stillAt)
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
        drags.close()
        player?.release()
        video.close()
    }

    companion object {
        private const val VIDEO = "cap:video"
        private const val MICROS = 1_000_000
        private const val TICK_MILLIS = 33L
        private const val FILM_DP = 56
        private const val MOVING_EDGE = 640
        private const val SHARP_EDGE = 1440
        private const val AHEAD = 0.05
        private const val PATIENCE_MILLIS = 32L
        private const val MOST_FAILURES = 3
        private const val FILL_LIMIT = 96L shl 20
        private const val METERED_FILL_LIMIT = 24L shl 20

        private fun millis(seconds: Double): Long = (seconds * 1000).roundToLong()
    }
}
