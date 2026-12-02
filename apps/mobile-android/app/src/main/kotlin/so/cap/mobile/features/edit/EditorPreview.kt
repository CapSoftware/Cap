package so.cap.mobile.features.edit

import android.content.Context
import androidx.annotation.OptIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import kotlin.math.abs
import kotlin.math.roundToInt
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
import so.cap.kit.EditTimeline

@OptIn(UnstableApi::class)
class EditorPreview(
    context: Context,
    client: OkHttpClient,
    private val url: String,
    private val listener: PreviewListener,
    duration: Double,
    private val cameraUrl: String? = null,
    private val cameraOffset: Double = 0.0,
) : PreviewPlayback {
    private val factory =
        DefaultMediaSourceFactory(
            DefaultDataSource.Factory(context, OkHttpDataSource.Factory(client))
        )

    val player: ExoPlayer = ExoPlayer.Builder(context).setMediaSourceFactory(factory).build()

    val sourcePlayer: ExoPlayer = ExoPlayer.Builder(context).setMediaSourceFactory(factory).build()

    val cameraPlayer: ExoPlayer? = cameraUrl?.let {
        ExoPlayer.Builder(context).setMediaSourceFactory(factory).build().apply { volume = 0f }
    }

    var videoAspect by mutableFloatStateOf(9f / 16f)
        private set

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var ticker: Job? = null

    val filmstrip =
        Filmstrip(
            client,
            url,
            duration,
            (THUMBNAIL_DP * context.resources.displayMetrics.density).roundToInt(),
            scope,
        )
    private var shown = EditTimeline(0.0)

    init {
        player.addListener(
            object : Player.Listener {
                override fun onIsPlayingChanged(playing: Boolean) {
                    ticker?.cancel()
                    if (!playing) return
                    ticker = scope.launch {
                        while (isActive) {
                            listener.played(outputTime)
                            followCamera()
                            delay(TICK_MILLIS)
                        }
                    }
                }

                override fun onPlaybackStateChanged(playbackState: Int) {
                    if (playbackState == Player.STATE_ENDED) listener.ended()
                }

                override fun onRenderedFirstFrame() {
                    listener.previewShown()
                }

                override fun onPlayerError(error: PlaybackException) {
                    listener.previewFailed()
                }

                override fun onVideoSizeChanged(videoSize: VideoSize) {
                    if (videoSize.width <= 0 || videoSize.height <= 0) return
                    videoAspect =
                        (videoSize.width * videoSize.pixelWidthHeightRatio / videoSize.height)
                            .coerceIn(MIN_ASPECT, MAX_ASPECT)
                }
            }
        )
        sourcePlayer.setMediaItem(MediaItem.fromUri(url))
        sourcePlayer.prepare()
    }

    private val outputTime: Double
        get() =
            shown.outputStarts.getOrElse(player.currentMediaItemIndex) { 0.0 } +
                player.currentPosition / 1000.0

    override fun show(timeline: EditTimeline, output: Double) {
        val (index, offset) = timeline.locate(output) ?: return
        shown = timeline
        player.setSeekParameters(SeekParameters.EXACT)
        player.setMediaItems(clipped(timeline, url, 0.0), index, millis(offset))
        player.prepare()
        cameraPlayer?.let { camera ->
            camera.setSeekParameters(SeekParameters.EXACT)
            camera.setMediaItems(
                clipped(timeline, cameraUrl ?: url, cameraOffset),
                index,
                millis(offset),
            )
            camera.prepare()
        }
    }

    private fun clipped(timeline: EditTimeline, uri: String, shift: Double): List<MediaItem> =
        timeline.clips.map { clip ->
            val end =
                if (clip.end >= timeline.sourceDuration) C.TIME_END_OF_SOURCE
                else millis(maxOf(0.0, clip.end - shift))
            MediaItem.Builder()
                .setUri(uri)
                .setClippingConfiguration(
                    MediaItem.ClippingConfiguration.Builder()
                        .setStartPositionMs(millis(maxOf(0.0, clip.start - shift)))
                        .setEndPositionMs(end)
                        .build()
                )
                .build()
        }

    override fun seek(output: Double, exact: Boolean) {
        val (index, offset) = shown.locate(output) ?: return
        val parameters = if (exact) SeekParameters.EXACT else SeekParameters.PREVIOUS_SYNC
        player.setSeekParameters(parameters)
        player.seekTo(index, millis(offset))
        cameraPlayer?.let { camera ->
            camera.setSeekParameters(parameters)
            camera.seekTo(index, millis(offset))
        }
    }

    override fun seekSource(time: Double, exact: Boolean) {
        sourcePlayer.setSeekParameters(
            if (exact) SeekParameters.EXACT else SeekParameters.PREVIOUS_SYNC
        )
        sourcePlayer.seekTo(millis(time))
    }

    override fun play() {
        player.play()
        cameraPlayer?.play()
    }

    override fun pause() {
        player.pause()
        cameraPlayer?.pause()
    }

    private fun followCamera() {
        val camera = cameraPlayer ?: return
        if (
            camera.currentMediaItemIndex != player.currentMediaItemIndex ||
                abs(camera.currentPosition - player.currentPosition) > CAMERA_DRIFT_MILLIS
        ) {
            camera.seekTo(player.currentMediaItemIndex, player.currentPosition)
        }
    }

    fun release() {
        scope.cancel()
        player.release()
        sourcePlayer.release()
        cameraPlayer?.release()
    }

    private fun millis(seconds: Double): Long = (seconds * 1000).roundToLong()

    private companion object {
        const val TICK_MILLIS = 33L
        const val CAMERA_DRIFT_MILLIS = 120L
        const val THUMBNAIL_DP = 96
        const val MIN_ASPECT = 0.4f
        const val MAX_ASPECT = 2.4f
    }
}
