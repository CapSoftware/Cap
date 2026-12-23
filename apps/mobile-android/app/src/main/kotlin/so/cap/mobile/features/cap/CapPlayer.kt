package so.cap.mobile.features.cap

import android.media.MediaFormat
import android.os.SystemClock
import android.view.Surface
import androidx.annotation.OptIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.net.toUri
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.Tracks
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.video.VideoFrameMetadataListener
import kotlin.math.abs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.PlaybackKind
import so.cap.kit.PlaybackSpeeds
import so.cap.kit.ResumePoint
import so.cap.kit.SeekQueue
import so.cap.mobile.app.PlaybackPreferences

internal data class CapVideo(
    val id: String,
    val url: String,
    val kind: PlaybackKind,
    val version: Long?,
    val title: String,
    val artist: String?,
    val duration: Double?,
    val artwork: String?,
)

@OptIn(UnstableApi::class)
class CapPlayer
internal constructor(
    private val engine: PlayerEngine,
    private val video: CapVideo,
    speed: Float,
    captions: Boolean,
    private val preferences: PlaybackPreferences,
    start: Double?,
    val resumedAt: Double?,
    autoplay: Boolean,
    aspect: Float?,
    private val onPresented: (CapPlayer) -> Unit,
    private val onFailed: () -> Unit,
) {
    private val lease = engine.acquire()

    val player: ExoPlayer = lease.player

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var ticker: Job? = null

    private var presentations = 0
    private var hasPicture = false
    private var watcher: MovementWatcher? = null
    private var released = false
    private var playsWhenPresented = autoplay

    var isFullscreen by mutableStateOf(false)

    var isPictureInPicture by mutableStateOf(false)

    internal var resumeSeen = false

    // The page stopped showing it, which nobody asked for: a video that failed plays on once fixed.
    internal var leftPlaying = false
        private set

    val controls = ControlsState(scope, visible = !autoplay)

    var currentTime by mutableDoubleStateOf(start ?: 0.0)
        private set

    var second by mutableIntStateOf((start ?: 0.0).toInt())
        private set

    // Read this only while drawing: it changes on every frame of playback.
    var drawnMillis by mutableLongStateOf(((start ?: 0.0) * 1000).toLong())
        private set

    var bufferedMillis by mutableLongStateOf(0)
        private set

    private val initialDuration = video.duration?.takeIf { it > 0 }

    internal var mediaDuration: Double? by mutableStateOf(null)
        private set

    val duration: Double?
        get() = mediaDuration ?: initialDuration

    var isPlaying by mutableStateOf(false)
        private set

    var wantsToPlay by mutableStateOf(autoplay)
        private set

    var isBuffering by mutableStateOf(false)
        private set

    var hasEnded by mutableStateOf(false)
        private set

    var hasFrame by mutableStateOf(false)
        private set

    var videoAspect by mutableFloatStateOf(aspect ?: DEFAULT_ASPECT)
        private set

    var knowsAspect by mutableStateOf(aspect != null)
        private set

    var rate by mutableFloatStateOf(speed)
        private set

    var heldRate: Float? by mutableStateOf(null)
        private set

    var captionsEnabled by mutableStateOf(captions)
        private set

    var qualities by mutableStateOf(emptyList<Int>())
        private set

    var quality: Int? by mutableStateOf(null)
        private set

    var scrubTime: Double? by mutableStateOf(null)
        private set

    var isScrubbing by mutableStateOf(false)
        private set

    private var wasPlayingBeforeScrub = false
    private val seeks = SeekQueue()
    private var seekStarted = 0L
    private var shown = start ?: 0.0
    private var inexact = false

    private val listener =
        object : Player.Listener {
            override fun onTimelineChanged(timeline: Timeline, reason: Int) {
                updateDuration()
            }

            override fun onPlaybackStateChanged(playbackState: Int) {
                isBuffering = playbackState == Player.STATE_BUFFERING && player.playWhenReady
                if (playbackState == Player.STATE_READY) updateDuration()
                if (playbackState == Player.STATE_ENDED && !isScrubbing) {
                    hasEnded = true
                    controls.show(autoHide = false)
                }
                updateControls()
            }

            override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
                wantsToPlay = playWhenReady
                if (!playWhenReady && hasPicture) hasFrame = true
                isBuffering = playWhenReady && player.playbackState == Player.STATE_BUFFERING
                updateControls()
            }

            override fun onIsPlayingChanged(playing: Boolean) {
                isPlaying = playing
                updateTime()
                ticker?.cancel()
                if (!playing) {
                    savePosition()
                    return
                }
                hasEnded = false
                ticker = scope.launch {
                    while (isActive) {
                        delay(TICK_MILLIS)
                        updateTime()
                    }
                }
            }

            override fun onRenderedFirstFrame() {
                hasPicture = true
                if (!wantsToPlay) hasFrame = true
                if (isScrubbing) frameLanded()
            }

            override fun onPlayerError(error: PlaybackException) {
                if (
                    error.errorCode == PlaybackException.ERROR_CODE_DECODING_FAILED &&
                        lease.failedDecoders.excludeFailedDecoder(error)
                ) {
                    val at = player.currentPosition
                    player.prepare()
                    player.seekTo(at)
                    return
                }
                onFailed()
            }

            override fun onTracksChanged(tracks: Tracks) {
                qualities =
                    videoTracks(tracks)
                        .map { it.third }
                        .distinct()
                        .sortedDescending()
                        .takeIf {
                            it.size > 1
                        } ?: emptyList()
            }

            override fun onVideoSizeChanged(videoSize: VideoSize) {
                if (videoSize.width <= 0 || videoSize.height <= 0) return
                videoAspect =
                    (videoSize.width * videoSize.pixelWidthHeightRatio / videoSize.height).coerceIn(
                        MIN_ASPECT,
                        MAX_ASPECT,
                    )
                knowsAspect = true
            }
        }

    init {
        player.addListener(listener)
        player.setPlaybackSpeed(speed)
        val item =
            MediaItem.Builder()
                .setUri(video.url)
                .setMimeType(video.kind.mimeType)
                .setMediaMetadata(
                    MediaMetadata.Builder()
                        .setTitle(video.title)
                        .setArtist(video.artist)
                        .setArtworkUri(video.artwork?.let(String::toUri))
                        .build()
                )
                .build()
        player.setMediaSource(
            engine.source(video.id, video.version, video.url, video.kind, item),
            ((start ?: 0.0) * 1000).toLong(),
        )
        player.prepare()
    }

    private fun updateControls() {
        controls.playingChanged(player.playWhenReady && player.playbackState != Player.STATE_ENDED)
    }

    private fun updateDuration() {
        val millis = player.duration
        if (millis <= 0) return
        val end = millis / 1000.0
        val known = mediaDuration != null
        mediaDuration = end
        scrubTime = scrubTime?.coerceAtMost(end)
        if (!known && player.currentPosition > millis) player.seekTo(millis)
        updateTime()
    }

    private fun updateTime() {
        val position = if (isScrubbing) currentTime else player.currentPosition / 1000.0
        currentTime = position.coerceIn(0.0, mediaDuration ?: Double.MAX_VALUE)
        second = currentTime.toInt()
        if (!isScrubbing) drawnMillis = (currentTime * 1000).toLong()
        bufferedMillis = player.bufferedPosition
    }

    fun drawFrame(stepMillis: Long) {
        if (isScrubbing) return
        val now = player.currentPosition
        if (abs(now - drawnMillis) >= stepMillis) drawnMillis = now
    }

    fun seek(seconds: Double, play: Boolean = true) {
        if (released) return
        val target = seconds.coerceIn(0.0, duration ?: seconds.coerceAtLeast(0.0))
        currentTime = target
        second = target.toInt()
        drawnMillis = (target * 1000).toLong()
        shown = target
        hasEnded = false
        player.seekTo((target * 1000).toLong())
        if (play) player.play()
    }

    fun presented() {
        presentations += 1
        if (released) return
        onPresented(this)
        if (playsWhenPresented) {
            playsWhenPresented = false
            player.play()
        }
    }

    private fun savePosition() {
        if (isScrubbing) return
        val position = if (hasEnded) null else ResumePoint.of(currentTime, duration)
        engine.scope.launch(start = CoroutineStart.UNDISPATCHED) {
            withContext(NonCancellable) { preferences.setPosition(video.id, position) }
        }
    }

    fun dismissed() {
        presentations -= 1
        scope.launch(Dispatchers.Main) {
            if (presentations > 0 || isPictureInPicture) return@launch
            leftPlaying = wantsToPlay
            player.pause()
        }
    }

    fun showOn(surface: Surface) {
        if (released) return
        player.setVideoSurface(surface)
        watcher = MovementWatcher().also(player::setVideoFrameMetadataListener)
    }

    fun leave(surface: Surface) {
        stopWatching()
        hasFrame = false
        hasPicture = false
        player.clearVideoSurface(surface)
    }

    // The first picture stands still until the sound starts, and so does the thumbnail over it. A
    // video that is about to play is only shown once it moves.
    private inner class MovementWatcher : VideoFrameMetadataListener {
        private var first = C.TIME_UNSET

        override fun onVideoFrameAboutToBeRendered(
            presentationTimeUs: Long,
            releaseTimeNs: Long,
            format: Format,
            mediaFormat: MediaFormat?,
        ) {
            if (first == C.TIME_UNSET) {
                first = presentationTimeUs
            } else if (presentationTimeUs != first) {
                scope.launch(Dispatchers.Main) {
                    if (watcher !== this@MovementWatcher) return@launch
                    stopWatching()
                    hasFrame = true
                }
            }
        }
    }

    private fun stopWatching() {
        watcher?.let(player::clearVideoFrameMetadataListener)
        watcher = null
    }

    fun togglePlay() {
        if (released) return
        if (wantsToPlay && !hasEnded) {
            player.pause()
        } else {
            if (hasEnded) seek(0.0, play = false)
            player.play()
        }
        controls.show()
    }

    fun skip(seconds: Double) {
        seek(currentTime + seconds, play = wantsToPlay)
    }

    fun cycleRate() = changeRate(PlaybackSpeeds.next(rate))

    fun changeRate(value: Float) {
        rate = value
        if (heldRate == null) player.setPlaybackSpeed(value)
        scope.launch { preferences.setSpeed(value) }
        controls.show()
    }

    fun hold(): Boolean {
        if (!isPlaying || heldRate != null) return false
        val faster = PlaybackSpeeds.whileHeld(rate)
        heldRate = faster
        player.setPlaybackSpeed(faster)
        return true
    }

    fun letGo() {
        if (heldRate == null) return
        heldRate = null
        player.setPlaybackSpeed(rate)
    }

    fun toggleCaptions() {
        val enabled = !captionsEnabled
        captionsEnabled = enabled
        scope.launch { preferences.setCaptionsEnabled(enabled) }
    }

    fun chooseQuality(height: Int?) {
        val selection = player.trackSelectionParameters.buildUpon().clearOverrides()
        if (height != null) {
            videoTracks(player.currentTracks)
                .firstOrNull { it.third == height }
                ?.let { (group, index) ->
                    selection.addOverride(TrackSelectionOverride(group.mediaTrackGroup, index))
                }
        }
        player.trackSelectionParameters = selection.build()
        quality = height
    }

    private fun videoTracks(tracks: Tracks): List<Triple<Tracks.Group, Int, Int>> =
        tracks.groups
            .filter { it.type == C.TRACK_TYPE_VIDEO }
            .flatMap { group ->
                (0 until group.length)
                    .filter { group.isTrackSupported(it) }
                    .map { Triple(group, it, group.getTrackFormat(it).height) }
            }
            .filter { it.third > 0 }

    fun beginScrub(): Boolean {
        if (isScrubbing || released) return false
        wasPlayingBeforeScrub = wantsToPlay && !hasEnded
        isScrubbing = true
        hasEnded = false
        controls.isScrubbing = true
        scrubTime = currentTime
        shown = currentTime
        seeks.clear()
        player.setScrubbingModeEnabled(true)
        player.pause()
        return true
    }

    fun updateScrub(seconds: Double) {
        if (!isScrubbing) return
        val target = seconds.coerceIn(0.0, duration ?: seconds.coerceAtLeast(0.0))
        scrubTime = target
        drawnMillis = (target * 1000).toLong()
        if (SystemClock.uptimeMillis() - seekStarted > STUCK_SEEK_MILLIS) seeks.clear()
        seeks.request(target)?.let(::seekWhileScrubbing)
    }

    // A long jump lands on the nearest keyframe at once and is corrected when the finger rests.
    // Close moves are exact from the start, or the picture would hop back to the same keyframe.
    private fun seekWhileScrubbing(target: Double) {
        inexact = abs(target - shown) > KEYFRAME_JUMP_SECONDS
        player.setSeekParameters(if (inexact) SeekParameters.CLOSEST_SYNC else SeekParameters.EXACT)
        shown = target
        seekStarted = SystemClock.uptimeMillis()
        player.seekTo((target * 1000).toLong())
    }

    private fun frameLanded() {
        val next = seeks.landed()
        val rest = scrubTime
        when {
            next != null -> seekWhileScrubbing(next)
            inexact && rest != null -> seeks.request(rest)?.let(::seekWhileScrubbing)
        }
    }

    fun endScrub(cancelled: Boolean = false) {
        if (!isScrubbing) return
        val target = if (cancelled) currentTime else scrubTime ?: currentTime
        isScrubbing = false
        controls.isScrubbing = false
        scrubTime = null
        seeks.clear()
        inexact = false
        player.setSeekParameters(SeekParameters.EXACT)
        player.setScrubbingModeEnabled(false)
        seek(target, play = wasPlayingBeforeScrub)
        if (!wasPlayingBeforeScrub) controls.show(autoHide = false)
    }

    fun release() {
        if (released) return
        if (duration != null) savePosition()
        stopWatching()
        released = true
        scope.cancel()
        player.removeListener(listener)
        engine.recycle(lease)
        isPlaying = false
        isBuffering = false
        wantsToPlay = false
    }

    companion object {
        internal const val SKIP_MILLIS = 10_000L
        internal const val SKIP_SECONDS = SKIP_MILLIS / 1000.0
        private const val TICK_MILLIS = 250L
        private const val MIN_ASPECT = 0.3f
        private const val MAX_ASPECT = 3f
        private const val DEFAULT_ASPECT = 16f / 9f
        private const val KEYFRAME_JUMP_SECONDS = 4.0
        private const val STUCK_SEEK_MILLIS = 400L
    }
}

internal val PlaybackKind.mimeType: String?
    get() =
        when (this) {
            PlaybackKind.MP4 -> null
            PlaybackKind.HLS -> MimeTypes.APPLICATION_M3U8
        }
