package so.cap.mobile.features.cap

import android.app.Activity
import android.app.PictureInPictureParams
import android.content.pm.PackageManager
import android.graphics.Rect
import android.os.Build
import android.util.Rational
import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface

class PictureInPicture(private val activity: Activity) {
    val isSupported: Boolean =
        activity.packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    var candidate: CapPlayer? by mutableStateOf(null)
        private set

    var player: CapPlayer? by mutableStateOf(null)
        private set

    var sourceRect: Rect? by mutableStateOf(null)
        private set

    fun shown(player: CapPlayer) {
        candidate = player
    }

    fun hidden(player: CapPlayer) {
        if (candidate !== player) return
        candidate = null
        sourceRect = null
    }

    fun placed(player: CapPlayer, bounds: Rect) {
        if (candidate === player && sourceRect != bounds) sourceRect = bounds
    }

    fun enter(): Boolean {
        val player = candidate ?: return false
        if (!isSupported) return false
        return try {
            activity.enterPictureInPictureMode(params(player))
        } catch (_: IllegalStateException) {
            false
        }
    }

    fun enterIfPlaying() {
        if (candidate?.isPlaying == true) enter()
    }

    fun modeChanged(active: Boolean, closed: Boolean) {
        val current = if (active) candidate else player
        current?.isPictureInPicture = active
        player = if (active) current else null
        if (!active && closed) current?.player?.pause()
    }

    fun update() {
        if (!isSupported || Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val player = candidate
        val builder = PictureInPictureParams.Builder()
        if (player != null) builder.setAspectRatio(rational(player.videoAspect))
        builder.setSourceRectHint(sourceRect)
        builder.setAutoEnterEnabled(player?.isPlaying == true)
        activity.setPictureInPictureParams(builder.build())
    }

    private fun params(player: CapPlayer): PictureInPictureParams =
        PictureInPictureParams.Builder()
            .setAspectRatio(rational(player.videoAspect))
            .setSourceRectHint(sourceRect)
            .build()

    private fun rational(aspect: Float): Rational =
        Rational((aspect.coerceIn(MIN_ASPECT, MAX_ASPECT) * 1000).toInt(), 1000)

    private companion object {
        const val MIN_ASPECT = 0.42f
        const val MAX_ASPECT = 2.39f
    }
}

val LocalPictureInPicture = staticCompositionLocalOf<PictureInPicture?> { null }

@Composable
fun PictureInPictureParamsEffect(pictureInPicture: PictureInPicture) {
    LaunchedEffect(pictureInPicture) {
        snapshotFlow {
            val player = pictureInPicture.candidate
            listOf(player, player?.isPlaying, player?.videoAspect, pictureInPicture.sourceRect)
        }
            .collect { pictureInPicture.update() }
    }
}

@OptIn(UnstableApi::class)
@Composable
fun PictureInPictureContent(player: CapPlayer) {
    DisposableEffect(player) {
        player.presented()
        onDispose { player.dismissed() }
    }
    Box(Modifier.fillMaxSize().background(Color.Black), contentAlignment = Alignment.Center) {
        PlayerSurface(
            player = player.player,
            modifier = Modifier.aspectRatio(player.videoAspect).clearAndSetSemantics {},
        )
    }
}
