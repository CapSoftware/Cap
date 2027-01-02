package so.cap.mobile.features.home

import androidx.annotation.OptIn
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.ui.compose.PlayerSurface
import androidx.media3.ui.compose.SURFACE_TYPE_TEXTURE_VIEW
import kotlinx.coroutines.delay
import okhttp3.OkHttpClient
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.Playback
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.features.cap.mimeType

// The peek starts in the middle because the first seconds of a recording look like every other
// recording. It makes no sound, and it is not counted as a view.
@OptIn(UnstableApi::class)
@Composable
internal fun PeekVideo(
    cap: CapSummary,
    api: CapApi,
    media: OkHttpClient,
    modifier: Modifier = Modifier,
) {
    if (cap.isProcessing) return
    var playback by remember(cap.id) { mutableStateOf<Playback?>(null) }
    LaunchedEffect(cap.id) {
        val id = CapId.parse(cap.id) ?: return@LaunchedEffect
        playback =
            try {
                api.playback(id)
            } catch (_: CapApiException) {
                null
            }
    }
    val found = playback ?: return
    val context = LocalContext.current
    val middle = ((cap.durationSeconds ?: 0.0) * 500).toLong()
    val player =
        remember(found.url) {
            ExoPlayer.Builder(context)
                .setMediaSourceFactory(DefaultMediaSourceFactory(OkHttpDataSource.Factory(media)))
                .build()
                .apply {
                    volume = 0f
                    val item =
                        MediaItem.Builder().setUri(found.url).setMimeType(found.kind.mimeType)
                    setMediaItem(item.build(), middle)
                    prepare()
                    play()
                }
        }
    var showsVideo by remember(player) { mutableStateOf(false) }
    var position by remember(player) { mutableFloatStateOf(0f) }
    var aspect by remember(player) { mutableFloatStateOf(PICTURE_ASPECT) }
    DisposableEffect(player) {
        val listener =
            object : Player.Listener {
                override fun onRenderedFirstFrame() {
                    showsVideo = true
                }

                override fun onVideoSizeChanged(videoSize: VideoSize) {
                    if (videoSize.width <= 0 || videoSize.height <= 0) return
                    aspect = videoSize.width * videoSize.pixelWidthHeightRatio / videoSize.height
                }

                override fun onPlaybackStateChanged(playbackState: Int) {
                    if (playbackState == Player.STATE_ENDED && player.duration > 0) {
                        player.seekTo(player.duration / 2)
                    }
                }
            }
        player.addListener(listener)
        onDispose {
            player.removeListener(listener)
            player.release()
        }
    }
    LifecycleStartEffect(player) {
        player.play()
        onStopOrDispose { player.pause() }
    }
    LaunchedEffect(player, showsVideo) {
        while (showsVideo) {
            val length = player.duration
            if (length > 0) position = player.currentPosition.toFloat() / length
            // Moving the hand on every frame would keep the whole screen drawing for nothing.
            delay((length / HAND_STEPS).coerceIn(33, 250))
        }
    }
    val shown by animateFloatAsState(if (showsVideo) 1f else 0f, CapMotion.fade())
    val hand = CapTheme.colors.playhead
    Box(modifier.graphicsLayer { alpha = shown }) {
        PlayerSurface(
            player = player,
            modifier =
                Modifier.fillMaxSize().graphicsLayer {
                    scaleX = (aspect / PICTURE_ASPECT).coerceAtLeast(1f)
                    scaleY = (PICTURE_ASPECT / aspect).coerceAtLeast(1f)
                },
            surfaceType = SURFACE_TYPE_TEXTURE_VIEW,
        )
        if (!showsVideo) return@Box
        Canvas(Modifier.fillMaxSize().testTag("peek-video")) {
            val inset = 14.dp.toPx()
            val y = size.height - 10.dp.toPx()
            val x = inset + (size.width - inset * 2) * position
            drawLine(
                Color.White.copy(alpha = 0.5f),
                Offset(inset, y),
                Offset(size.width - inset, y),
                2.dp.toPx(),
            )
            drawCapHand(Offset(x, y + 3.dp.toPx()), 18.dp.toPx(), hand, headWidth = 9.dp)
        }
    }
}

private const val PICTURE_ASPECT = 16f / 9f
private const val HAND_STEPS = 600
