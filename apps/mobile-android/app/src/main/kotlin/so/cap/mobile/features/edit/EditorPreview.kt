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
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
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
    private val model: EditorModel,
) {
    private val factory = DefaultMediaSourceFactory(OkHttpDataSource.Factory(client))

    val player: ExoPlayer = ExoPlayer.Builder(context).setMediaSourceFactory(factory).build()

    val sourcePlayer: ExoPlayer = ExoPlayer.Builder(context).setMediaSourceFactory(factory).build()

    var videoAspect by mutableFloatStateOf(9f / 16f)
        private set

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var ticker: Job? = null

    val filmstrip =
        Filmstrip(
            client,
            url,
            model.state.duration,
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
                            model.played(outputTime)
                            delay(TICK_MILLIS)
                        }
                    }
                }

                override fun onPlaybackStateChanged(playbackState: Int) {
                    if (playbackState == Player.STATE_ENDED) model.ended()
                }

                override fun onRenderedFirstFrame() {
                    model.previewShown()
                }

                override fun onPlayerError(error: PlaybackException) {
                    model.previewFailed()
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

    fun show(timeline: EditTimeline, output: Double) {
        val (index, offset) = timeline.locate(output) ?: return
        shown = timeline
        val items =
            timeline.clips.map { clip ->
                val end =
                    if (clip.end >= timeline.sourceDuration) C.TIME_END_OF_SOURCE
                    else millis(clip.end)
                MediaItem.Builder()
                    .setUri(url)
                    .setClippingConfiguration(
                        MediaItem.ClippingConfiguration.Builder()
                            .setStartPositionMs(millis(clip.start))
                            .setEndPositionMs(end)
                            .build()
                    )
                    .build()
            }
        player.setSeekParameters(SeekParameters.EXACT)
        player.setMediaItems(items, index, millis(offset))
        player.prepare()
    }

    fun seek(output: Double, exact: Boolean) {
        val (index, offset) = shown.locate(output) ?: return
        player.setSeekParameters(if (exact) SeekParameters.EXACT else SeekParameters.PREVIOUS_SYNC)
        player.seekTo(index, millis(offset))
    }

    fun seekSource(time: Double, exact: Boolean) {
        sourcePlayer.setSeekParameters(
            if (exact) SeekParameters.EXACT else SeekParameters.PREVIOUS_SYNC
        )
        sourcePlayer.seekTo(millis(time))
    }

    fun play() {
        player.play()
    }

    fun pause() {
        player.pause()
    }

    fun release() {
        scope.cancel()
        player.release()
        sourcePlayer.release()
    }

    private fun millis(seconds: Double): Long = (seconds * 1000).roundToLong()

    private companion object {
        const val TICK_MILLIS = 33L
        const val THUMBNAIL_DP = 96
        const val MIN_ASPECT = 0.4f
        const val MAX_ASPECT = 2.4f
    }
}
