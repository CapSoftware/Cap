package so.cap.mobile.features.cap

import android.content.Context
import androidx.annotation.OptIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.PlaybackKind
import so.cap.mobile.app.PlaybackPreferences

@OptIn(UnstableApi::class)
class CapPlayer(
    context: Context,
    client: OkHttpClient,
    url: String,
    kind: PlaybackKind,
    speed: Float,
    captions: Boolean,
    private val preferences: PlaybackPreferences,
    title: String,
    artist: String?,
    knownDuration: Double?,
    private var pendingStart: Double?,
    private val onFailed: () -> Unit,
) {
    private val failedDecoders = FailedDecoderTracker()

    private val mediaCodecSelector =
        MediaCodecSelector { mimeType, requiresSecureDecoder, requiresTunnelingDecoder ->
            failedDecoders.filter(
                MediaCodecSelector.DEFAULT.getDecoderInfos(
                    mimeType,
                    requiresSecureDecoder,
                    requiresTunnelingDecoder,
                )
            )
        }

    val player: ExoPlayer =
        ExoPlayer.Builder(
                context,
                DefaultRenderersFactory(context).setMediaCodecSelector(mediaCodecSelector),
            )
            .setMediaSourceFactory(DefaultMediaSourceFactory(OkHttpDataSource.Factory(client)))
            .setSeekBackIncrementMs(SKIP_MILLIS)
            .setSeekForwardIncrementMs(SKIP_MILLIS)
            .setHandleAudioBecomingNoisy(true)
            .build()

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var ticker: Job? = null

    private var presentations = 0
    private var released = false

    var isFullscreen by mutableStateOf(false)

    var isPictureInPicture by mutableStateOf(false)

    val controls = ControlsState(scope)

    var currentTime by mutableDoubleStateOf(0.0)
        private set

    private val initialDuration = knownDuration?.takeIf { it > 0 }

    internal var mediaDuration: Double? by mutableStateOf(null)
        private set

    val duration: Double?
        get() = mediaDuration ?: initialDuration

    var isPlaying by mutableStateOf(false)
        private set

    var isBuffering by mutableStateOf(false)
        private set

    var hasEnded by mutableStateOf(false)
        private set

    var videoAspect by mutableFloatStateOf(16f / 9f)
        private set

    var rate by mutableFloatStateOf(speed)
        private set

    var captionsEnabled by mutableStateOf(captions)
        private set

    var scrubTime: Double? by mutableStateOf(null)
        private set

    var isScrubbing by mutableStateOf(false)
        private set

    private var wasPlayingBeforeScrub = false

    init {
        player.addListener(
            object : Player.Listener {
                private var waitingForSurface = true

                override fun onSurfaceSizeChanged(width: Int, height: Int) {
                    if (!waitingForSurface || released || width <= 0 || height <= 0) return
                    waitingForSurface = false
                    player.prepare()
                }

                override fun onTimelineChanged(timeline: Timeline, reason: Int) {
                    updateDuration()
                }

                override fun onPlaybackStateChanged(playbackState: Int) {
                    isBuffering = playbackState == Player.STATE_BUFFERING && player.playWhenReady
                    when (playbackState) {
                        Player.STATE_READY -> ready()
                        Player.STATE_ENDED -> {
                            hasEnded = true
                            controls.show(autoHide = false)
                        }
                        Player.STATE_IDLE,
                        Player.STATE_BUFFERING -> {}
                    }
                }

                override fun onIsPlayingChanged(playing: Boolean) {
                    isPlaying = playing
                    updateTime()
                    controls.playingChanged(playing)
                    ticker?.cancel()
                    if (!playing) return
                    hasEnded = false
                    ticker = scope.launch {
                        while (isActive) {
                            delay(TICK_MILLIS)
                            updateTime()
                        }
                    }
                }

                override fun onPlayerError(error: PlaybackException) {
                    if (
                        error.errorCode == PlaybackException.ERROR_CODE_DECODING_FAILED &&
                            failedDecoders.excludeFailedDecoder(error)
                    ) {
                        val at = player.currentPosition
                        player.prepare()
                        player.seekTo(at)
                        return
                    }
                    onFailed()
                }

                override fun onVideoSizeChanged(videoSize: VideoSize) {
                    if (videoSize.width <= 0 || videoSize.height <= 0) return
                    videoAspect =
                        (videoSize.width * videoSize.pixelWidthHeightRatio / videoSize.height)
                            .coerceIn(MIN_ASPECT, MAX_ASPECT)
                }
            }
        )
        player.setPlaybackSpeed(speed)
        player.setMediaItem(
            MediaItem.Builder()
                .setUri(url)
                .setMimeType(kind.mimeType)
                .setMediaMetadata(MediaMetadata.Builder().setTitle(title).setArtist(artist).build())
                .build()
        )
    }

    private fun ready() {
        updateDuration()
        val start = pendingStart ?: return
        pendingStart = null
        seek(start, play = presentations > 0)
    }

    private fun updateDuration() {
        val millis = player.duration
        if (millis <= 0) return
        val end = millis / 1000.0
        mediaDuration = end
        scrubTime = scrubTime?.coerceAtMost(end)
        updateTime()
    }

    private fun updateTime() {
        val position = if (isScrubbing) currentTime else player.currentPosition / 1000.0
        currentTime = position.coerceIn(0.0, mediaDuration ?: Double.MAX_VALUE)
    }

    fun seek(seconds: Double, play: Boolean = true) {
        val target = seconds.coerceIn(0.0, duration ?: seconds.coerceAtLeast(0.0))
        currentTime = target
        hasEnded = false
        player.seekTo((target * 1000).toLong())
        if (play) player.play()
    }

    fun presented() {
        presentations += 1
    }

    fun dismissed() {
        presentations -= 1
        scope.launch(Dispatchers.Main) {
            if (presentations == 0 && !isFullscreen && !isPictureInPicture) player.pause()
        }
    }

    fun togglePlay() {
        if (released) return
        if (isPlaying || (isBuffering && player.playWhenReady)) {
            player.pause()
        } else {
            if (hasEnded) seek(0.0, play = false)
            player.play()
        }
        controls.show()
    }

    fun skip(seconds: Double) {
        seek(currentTime + seconds, play = isPlaying)
        controls.show()
    }

    fun changeRate(value: Float) {
        rate = value
        player.setPlaybackSpeed(value)
        scope.launch { preferences.setSpeed(value) }
        controls.show()
    }

    fun toggleCaptions() {
        val enabled = !captionsEnabled
        captionsEnabled = enabled
        scope.launch { preferences.setCaptionsEnabled(enabled) }
        controls.show()
    }

    fun beginScrub(): Boolean {
        if (isScrubbing) return false
        wasPlayingBeforeScrub = isPlaying
        isScrubbing = true
        controls.isScrubbing = true
        scrubTime = currentTime
        player.setScrubbingModeEnabled(true)
        player.pause()
        controls.show(autoHide = false)
        return true
    }

    fun updateScrub(seconds: Double) {
        if (!isScrubbing) return
        val target = seconds.coerceIn(0.0, duration ?: seconds.coerceAtLeast(0.0))
        scrubTime = target
        player.seekTo((target * 1000).toLong())
    }

    fun endScrub() {
        val target = scrubTime ?: return
        if (!isScrubbing) return
        isScrubbing = false
        controls.isScrubbing = false
        scrubTime = null
        player.setScrubbingModeEnabled(false)
        seek(target, play = wasPlayingBeforeScrub)
        controls.scheduleHide()
    }

    fun release() {
        if (released) return
        released = true
        scope.cancel()
        player.release()
        isPlaying = false
        isBuffering = false
    }

    private companion object {
        const val SKIP_MILLIS = 10_000L
        const val TICK_MILLIS = 250L
        const val MIN_ASPECT = 0.3f
        const val MAX_ASPECT = 3f
    }
}

internal val PlaybackKind.mimeType: String?
    get() =
        when (this) {
            PlaybackKind.MP4 -> null
            PlaybackKind.HLS -> MimeTypes.APPLICATION_M3U8
        }
