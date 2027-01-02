package so.cap.mobile.features.cap

import android.app.PendingIntent
import android.app.PictureInPictureParams
import android.app.RemoteAction
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.graphics.Rect
import android.graphics.drawable.Icon
import android.os.Build
import android.util.Rational
import androidx.activity.ComponentActivity
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.core.content.ContextCompat
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons

class PictureInPicture(private val activity: ComponentActivity) {
    val isSupported: Boolean =
        activity.packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    private val action = "${activity.packageName}.PICTURE_IN_PICTURE"

    private val buttons =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                val player = player ?: return
                when (intent.getIntExtra(BUTTON, 0)) {
                    BACK -> player.skip(-CapPlayer.SKIP_SECONDS)
                    FORWARD -> player.skip(CapPlayer.SKIP_SECONDS)
                    TOGGLE -> player.togglePlay()
                }
            }
        }

    init {
        if (isSupported) {
            ContextCompat.registerReceiver(
                activity,
                buttons,
                IntentFilter(action),
                ContextCompat.RECEIVER_NOT_EXPORTED,
            )
            activity.lifecycle.addObserver(
                object : DefaultLifecycleObserver {
                    override fun onDestroy(owner: LifecycleOwner) {
                        activity.unregisterReceiver(buttons)
                    }
                }
            )
        }
    }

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
        val player = candidate
        if (!isSupported) return
        if (player == null) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                activity.setPictureInPictureParams(
                    PictureInPictureParams.Builder().setAutoEnterEnabled(false).build()
                )
            }
            return
        }
        activity.setPictureInPictureParams(params(player))
    }

    private fun params(player: CapPlayer): PictureInPictureParams =
        PictureInPictureParams.Builder()
            .setAspectRatio(rational(player.videoAspect))
            .setSourceRectHint(sourceRect)
            .setActions(actions(player))
            .apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    setSeamlessResizeEnabled(true)
                    setAutoEnterEnabled(player.isPlaying)
                }
            }
            .build()

    private fun actions(player: CapPlayer): List<RemoteAction> =
        listOf(
            button(BACK, CapIcons.Back10, R.string.player_back),
            when {
                player.hasEnded -> button(TOGGLE, CapIcons.Replay, R.string.player_replay)
                player.wantsToPlay -> button(TOGGLE, CapIcons.Pause, R.string.player_pause)
                else -> button(TOGGLE, CapIcons.Play, R.string.player_play)
            },
            button(FORWARD, CapIcons.Forward10, R.string.player_forward),
        )

    private fun button(
        code: Int,
        @DrawableRes icon: Int,
        @StringRes label: Int,
    ): RemoteAction {
        val text = activity.getString(label)
        val press =
            PendingIntent.getBroadcast(
                activity,
                code,
                Intent(action).setPackage(activity.packageName).putExtra(BUTTON, code),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
        return RemoteAction(Icon.createWithResource(activity, icon), text, text, press)
    }

    private fun rational(aspect: Float): Rational =
        Rational((aspect.coerceIn(MIN_ASPECT, MAX_ASPECT) * 1000).toInt(), 1000)

    private companion object {
        const val MIN_ASPECT = 0.42f
        const val MAX_ASPECT = 2.39f
        const val BUTTON = "button"
        const val BACK = 1
        const val TOGGLE = 2
        const val FORWARD = 3
    }
}

val LocalPictureInPicture = staticCompositionLocalOf<PictureInPicture?> { null }

@Composable
fun PictureInPictureParamsEffect(pictureInPicture: PictureInPicture) {
    LaunchedEffect(pictureInPicture) {
        snapshotFlow {
            val player = pictureInPicture.candidate
            listOf(
                player,
                player?.isPlaying,
                player?.wantsToPlay,
                player?.hasEnded,
                player?.videoAspect,
                pictureInPicture.sourceRect,
            )
        }
            .collect { pictureInPicture.update() }
    }
}
