package so.cap.mobile.features.edit

import android.content.Context
import androidx.annotation.OptIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.Player
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.HiddenArea
import so.cap.mobile.features.cap.FailedDecoderTracker
import so.cap.mobile.features.studio.HidePreview

@OptIn(UnstableApi::class)
class EditorPreview(
    context: Context,
    client: OkHttpClient,
    private val url: String,
    private val listener: PreviewListener,
    private val cameraUrl: String? = null,
    private val cameraOffset: Double = 0.0,
    private val cameraDuration: Double? = null,
) : PreviewPlayback {
    private val factory =
        DefaultMediaSourceFactory(
            DefaultDataSource.Factory(context, OkHttpDataSource.Factory(client))
        )

    private val cover = HidePreview(context)
    private val sourceCover = HidePreview(context)

    val player: ExoPlayer = previewPlayer(context, cover, listener::previewFailed)

    private val source = lazy {
        previewPlayer(context, sourceCover).apply {
            if (covering) setVideoEffects(listOf(sourceCover.effect))
            setMediaItem(MediaItem.fromUri(url))
            prepare()
        }
    }

    val sourcePlayer: ExoPlayer by source

    /** What to cover, in source seconds. Nothing is drawn through effects until there is any. */
    var hidden: List<HiddenArea> = emptyList()
        set(value) {
            val first = !covering && value.isNotEmpty()
            field = value
            cover.areas = value
            sourceCover.areas = value
            if (first) startCovering()
        }

    private var covering = false

    val cameraPlayer: ExoPlayer? = cameraUrl?.let {
        previewPlayer(context, ClipSpeedRenderers(context)).apply { volume = 0f }
    }

    var videoAspect by mutableFloatStateOf(9f / 16f)
        private set

    var cameraShown by mutableStateOf(true)
        private set

    /** Told once per start, when a frame that plays has reached its surface. */
    var onScreenDrawn: () -> Unit = {}
    var onCameraDrawn: () -> Unit = {}

    val plays: Boolean
        get() =
            player.playWhenReady &&
                player.playbackState != Player.STATE_IDLE &&
                player.playbackState != Player.STATE_ENDED

    private var cameraClips = emptyList<CameraClip>()

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var ticker: Job? = null

    private var shown = EditTimeline(0.0)

    init {
        player.addListener(
            object : Player.Listener {
                override fun onIsPlayingChanged(playing: Boolean) {
                    ticker?.cancel()
                    if (!playing) return
                    ticker = scope.launch {
                        while (isActive) {
                            listener.played(position)
                            followCamera()
                            delay(TICK_MILLIS)
                        }
                    }
                }

                override fun onMediaItemTransition(mediaItem: MediaItem?, reason: Int) {
                    followSpeed()
                }

                override fun onPlaybackStateChanged(playbackState: Int) {
                    if (playbackState == Player.STATE_ENDED) listener.ended()
                }

                override fun onRenderedFirstFrame() {
                    listener.previewShown()
                }

                override fun onVideoSizeChanged(videoSize: VideoSize) {
                    if (videoSize.width <= 0 || videoSize.height <= 0) return
                    videoAspect =
                        (videoSize.width * videoSize.pixelWidthHeightRatio / videoSize.height)
                            .coerceIn(MIN_ASPECT, MAX_ASPECT)
                }
            }
        )
    }

    /** Effects only take hold when a player prepares, so both start again where they were. */
    private fun startCovering() {
        covering = true
        val covers = buildList {
            add(player to cover)
            if (source.isInitialized()) add(sourcePlayer to sourceCover)
        }
        for ((player, cover) in covers) {
            val clip = player.currentMediaItemIndex
            val position = player.currentPosition
            player.setVideoEffects(listOf(cover.effect))
            if (player.mediaItemCount == 0) continue
            player.stop()
            player.seekTo(clip, position)
            player.prepare()
        }
    }

    private fun previewPlayer(
        context: Context,
        renderers: ClipSpeedRenderers,
        onFailure: () -> Unit = {},
    ): ExoPlayer {
        val failed = FailedDecoderTracker()
        renderers.setEnableDecoderFallback(true).setMediaCodecSelector { mime, secure, tunnelling ->
            failed.filter(MediaCodecSelector.DEFAULT.getDecoderInfos(mime, secure, tunnelling))
        }
        val preview = ExoPlayer.Builder(context, renderers).setMediaSourceFactory(factory).build()
        preview.addListener(
            object : Player.Listener {
                override fun onPlayerError(error: PlaybackException) {
                    if (
                        error.errorCode == PlaybackException.ERROR_CODE_DECODING_FAILED &&
                            failed.excludeFailedDecoder(error)
                    ) {
                        val clip = preview.currentMediaItemIndex
                        val position = preview.currentPosition
                        preview.prepare()
                        preview.seekTo(clip, position)
                    } else onFailure()
                }
            }
        )
        return preview
    }

    private val speed: Double
        get() = shown.clips.getOrNull(player.currentMediaItemIndex)?.speed ?: 1.0

    val position: Double
        get() =
            shown.outputStarts.getOrElse(player.currentMediaItemIndex) { 0.0 } +
                player.currentPosition / 1000.0 / speed

    override fun show(timeline: EditTimeline, output: Double) {
        val (index, offset) = timeline.locate(output) ?: return
        shown = timeline
        player.setSeekParameters(SeekParameters.EXACT)
        player.setMediaItems(clipped(timeline, url), index, millis(offset))
        player.prepare()
        cameraPlayer?.let { camera ->
            cameraClips = cameraClips(timeline, cameraOffset, cameraDuration)
            camera.setSeekParameters(SeekParameters.EXACT)
            camera.setMediaItems(
                cameraClips.zip(timeline.clips) { camera, clip ->
                    clipped(cameraUrl ?: url, camera.startMs, camera.endMs, clip.speed)
                },
                index,
                cameraPosition(index, millis(offset)).coerceAtLeast(0),
            )
            camera.prepare()
            cameraShown = showsCamera(index, cameraPosition(index, millis(offset)))
        }
        followSpeed()
    }

    /** The sound follows its clip by itself; this is for clips and cameras that have none. */
    private fun followSpeed() {
        val parameters = PlaybackParameters(speed.toFloat())
        if (player.playbackParameters != parameters) player.playbackParameters = parameters
        if (cameraPlayer?.playbackParameters != parameters)
            cameraPlayer?.playbackParameters = parameters
    }

    private fun clipped(timeline: EditTimeline, uri: String): List<MediaItem> =
        timeline.clips.map { clip ->
            clipped(
                uri,
                millis(clip.start),
                if (clip.end >= timeline.sourceDuration) null else millis(clip.end),
                clip.speed,
            )
        }

    private fun clipped(uri: String, startMs: Long, endMs: Long?, speed: Double): MediaItem =
        MediaItem.Builder()
            .setUri(uri)
            .setClipSpeed(speed)
            .setClippingConfiguration(
                MediaItem.ClippingConfiguration.Builder()
                    .setStartPositionMs(startMs)
                    .setEndPositionMs(endMs ?: C.TIME_END_OF_SOURCE)
                    .build()
            )
            .build()

    private fun cameraPosition(index: Int, positionMs: Long): Long =
        positionMs - (cameraClips.getOrNull(index)?.leadMs ?: 0)

    private fun showsCamera(index: Int, positionMs: Long): Boolean =
        cameraClips.getOrNull(index)?.showsAt(positionMs) == true

    override fun seek(output: Double, exact: Boolean) {
        val (index, offset) = shown.locate(output) ?: return
        val parameters = if (exact) SeekParameters.EXACT else SeekParameters.PREVIOUS_SYNC
        player.setSeekParameters(parameters)
        player.seekTo(index, millis(offset))
        cameraPlayer?.let { camera ->
            val position = cameraPosition(index, millis(offset))
            camera.setSeekParameters(parameters)
            camera.seekTo(index, position.coerceAtLeast(0))
            cameraShown = showsCamera(index, position)
        }
    }

    override fun seekSource(time: Double, exact: Boolean) {
        sourcePlayer.setSeekParameters(
            if (exact) SeekParameters.EXACT else SeekParameters.PREVIOUS_SYNC
        )
        sourcePlayer.seekTo(millis(time))
    }

    override fun play() {
        awaitFrame(player) { onScreenDrawn() }
        cameraPlayer?.let { camera -> awaitFrame(camera) { onCameraDrawn() } }
        player.play()
        val position = cameraPosition(player.currentMediaItemIndex, player.currentPosition)
        if (cameraShown && position >= 0) cameraPlayer?.play()
    }

    private fun awaitFrame(player: ExoPlayer, drawn: () -> Unit) {
        val seen = AtomicBoolean()
        player.setVideoFrameMetadataListener { _, releaseTimeNs, _, _ ->
            if (seen.getAndSet(true)) return@setVideoFrameMetadataListener
            val wait = (releaseTimeNs - System.nanoTime()) / NANOS_PER_MILLI
            scope.launch {
                delay(wait.coerceIn(0, LONGEST_RELEASE_MILLIS) + TICK_MILLIS)
                if (plays) drawn()
            }
        }
    }

    override fun pause() {
        player.pause()
        cameraPlayer?.pause()
    }

    private fun followCamera() {
        val camera = cameraPlayer ?: return
        val index = player.currentMediaItemIndex
        val position = cameraPosition(index, player.currentPosition)
        cameraShown = showsCamera(index, position)
        if (!cameraShown || position < 0) {
            camera.pause()
            if (
                position < 0 &&
                    (camera.currentMediaItemIndex != index || camera.currentPosition != 0L)
            ) {
                camera.seekTo(index, 0)
            }
            return
        }
        if (!camera.playWhenReady) camera.play()
        if (
            camera.currentMediaItemIndex != index ||
                abs(camera.currentPosition - position) > CAMERA_DRIFT_MILLIS
        ) {
            camera.seekTo(index, position)
        }
    }

    fun release() {
        scope.cancel()
        player.release()
        if (source.isInitialized()) sourcePlayer.release()
        cameraPlayer?.release()
    }

    private companion object {
        const val TICK_MILLIS = 33L
        const val NANOS_PER_MILLI = 1_000_000L
        const val LONGEST_RELEASE_MILLIS = 100L
        const val CAMERA_DRIFT_MILLIS = 120L
        const val MIN_ASPECT = 0.4f
        const val MAX_ASPECT = 2.4f
    }
}

internal data class CameraClip(
    val leadMs: Long,
    val startMs: Long,
    val endMs: Long?,
    val visibleMs: Long?,
) {
    fun showsAt(positionMs: Long): Boolean =
        positionMs >= -CAMERA_HOLD_MILLIS &&
            (visibleMs == null || (visibleMs > 0 && positionMs < visibleMs))
}

/**
 * How long before its footage starts the camera already shows its first frame. Cameras open a few
 * hundredths of a second after the screen recording starts, and without this the bubble would be
 * missing from the first frame of the editor.
 */
internal const val CAMERA_HOLD_MILLIS = 100L

internal fun cameraClips(
    timeline: EditTimeline,
    offset: Double,
    cameraDuration: Double? = null,
): List<CameraClip> =
    timeline.clips.map { clip ->
        val start = clip.start - offset
        val end = clip.end - offset
        val startMs = millis(max(0.0, start))
        val endMs = millis(end)
        val durationMs = cameraDuration?.let(::millis)
        val visibleEndMs = min(endMs, durationMs ?: endMs)
        val measuredVisibleMs = max(0L, visibleEndMs - startMs)
        val visibleMs =
            if (measuredVisibleMs == 0L) 0L
            else if (durationMs == null || durationMs >= endMs) null else measuredVisibleMs
        val clippedEndMs =
            if (visibleMs == 0L) null
            else if (durationMs != null && durationMs < endMs) visibleEndMs
            else if (clip.end >= timeline.sourceDuration) null else endMs
        CameraClip(
            leadMs = millis(cameraLead(clip, offset)),
            startMs = startMs,
            endMs = clippedEndMs,
            visibleMs = visibleMs,
        )
    }

internal sealed interface CameraSequencePiece {
    val durationMs: Long

    data class Gap(override val durationMs: Long) : CameraSequencePiece

    data class Hold(override val durationMs: Long) : CameraSequencePiece

    data class Media(val startMs: Long, val endMs: Long) : CameraSequencePiece {
        override val durationMs: Long
            get() = endMs - startMs
    }
}

internal fun cameraSequencePieces(
    clips: List<EditRange>,
    offset: Double,
    cameraDuration: Double?,
    holdMs: Long = CAMERA_HOLD_MILLIS,
): List<CameraSequencePiece> {
    val offsetMs = millis(offset)
    val durationMs = cameraDuration?.let(::millis)
    return clips.flatMap { clip ->
        val clipStartMs = millis(clip.start)
        val clipEndMs = millis(clip.end)
        val startMs = clipStartMs - offsetMs
        val endMs = clipEndMs - offsetMs
        val visibleStartMs = max(0L, startMs)
        val visibleEndMs = min(endMs, durationMs ?: endMs)
        buildList {
            if (visibleEndMs <= visibleStartMs) {
                add(CameraSequencePiece.Gap(clipEndMs - clipStartMs))
            } else {
                if (visibleStartMs > startMs) {
                    val leadMs = visibleStartMs - startMs
                    val heldMs = min(leadMs, holdMs)
                    if (leadMs > heldMs) add(CameraSequencePiece.Gap(leadMs - heldMs))
                    if (heldMs > 0) add(CameraSequencePiece.Hold(heldMs))
                }
                add(CameraSequencePiece.Media(visibleStartMs, visibleEndMs))
                if (endMs > visibleEndMs) add(CameraSequencePiece.Gap(endMs - visibleEndMs))
            }
        }
    }
}

internal fun cameraCovers(
    clips: List<EditRange>,
    offset: Double,
    output: Double,
    cameraDuration: Double? = null,
    holdMs: Long = CAMERA_HOLD_MILLIS,
): Boolean {
    var clipStart = 0.0
    for (clip in clips) {
        if (output < clipStart + clip.outputDuration) {
            val cameraTime = clip.start + (output - clipStart) * clip.speed - offset
            if (cameraDuration != null && cameraTime >= cameraDuration) return false
            if (cameraTime >= 0.0) return true
            val footage = clip.end > offset && (cameraDuration == null || cameraDuration > 0.0)
            return footage && cameraTime >= -holdMs / 1000.0
        }
        clipStart += clip.outputDuration
    }
    return false
}

private fun cameraLead(clip: EditRange, offset: Double): Double =
    min(clip.duration, max(0.0, offset - clip.start))

private fun millis(seconds: Double): Long = (seconds * 1000).roundToLong()
