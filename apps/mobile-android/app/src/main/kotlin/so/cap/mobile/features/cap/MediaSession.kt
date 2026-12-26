package so.cap.mobile.features.cap

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.annotation.OptIn
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.session.CommandButton
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R

class NowPlaying {
    var player: CapPlayer? = null
        private set

    internal var onChange: ((CapPlayer?) -> Unit)? = null

    fun attach(context: Context, player: CapPlayer) {
        this.player = player
        val change = onChange
        if (change != null) {
            change(player)
        } else {
            context.startService(Intent(context, PlaybackService::class.java))
        }
    }

    fun detach(player: CapPlayer) {
        if (this.player !== player) return
        this.player = null
        onChange?.invoke(null)
    }
}

class PlaybackService : MediaSessionService() {
    private var session: MediaSession? = null
    private val change: (CapPlayer?) -> Unit = ::show

    private val nowPlaying: NowPlaying
        get() = (application as CapApplication).nowPlaying

    override fun onCreate() {
        super.onCreate()
        nowPlaying.onChange = change
        show(nowPlaying.player)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val result = super.onStartCommand(intent, flags, startId)
        nowPlaying.onChange = change
        show(nowPlaying.player)
        return result
    }

    @OptIn(UnstableApi::class)
    private fun show(player: CapPlayer?) {
        val current = session
        when {
            player == null -> {
                release()
                stopSelf()
            }
            current != null -> current.player = player.player
            else -> {
                val activity =
                    PendingIntent.getActivity(
                        this,
                        0,
                        Intent(this, MainActivity::class.java),
                        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                    )
                val created =
                    MediaSession.Builder(this, player.player)
                        .setSessionActivity(activity)
                        .setMediaButtonPreferences(skips())
                        .build()
                session = created
                addSession(created)
            }
        }
    }

    @OptIn(UnstableApi::class)
    private fun skips(): List<CommandButton> =
        listOf(
            CommandButton.Builder(CommandButton.ICON_SKIP_BACK_10)
                .setDisplayName(getString(R.string.player_back))
                .setPlayerCommand(Player.COMMAND_SEEK_BACK)
                .build(),
            CommandButton.Builder(CommandButton.ICON_SKIP_FORWARD_10)
                .setDisplayName(getString(R.string.player_forward))
                .setPlayerCommand(Player.COMMAND_SEEK_FORWARD)
                .build(),
        )

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? = session

    private fun release() {
        if (nowPlaying.onChange === change) nowPlaying.onChange = null
        session?.release()
        session = null
    }

    override fun onDestroy() {
        release()
        super.onDestroy()
    }
}
