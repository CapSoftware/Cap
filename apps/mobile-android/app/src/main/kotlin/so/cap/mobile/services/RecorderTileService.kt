package so.cap.mobile.services

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import androidx.core.net.toUri
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import so.cap.kit.DeepLink
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.record.RecorderSurfaceState
import so.cap.mobile.features.record.RecorderSurfaceStatus
import so.cap.mobile.features.record.recordingClock

class RecorderTileService : TileService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var listening: Job? = null

    override fun onStartListening() {
        super.onStartListening()
        listening?.cancel()
        listening = scope.launch {
            surfaces().state.collectLatest(::render)
        }
    }

    override fun onStopListening() {
        listening?.cancel()
        listening = null
        super.onStopListening()
    }

    @Suppress("DEPRECATION")
    @SuppressLint("StartActivityAndCollapseDeprecated")
    override fun onClick() {
        super.onClick()
        val state = surfaces().state.value
        val start = state.status == RecorderSurfaceStatus.Idle
        val token = if (start) surfaces().prepareStart(null) else null
        val intent =
            Intent(
                    Intent.ACTION_VIEW,
                    DeepLink.recorderUrl(mode = null, start = start).toUri(),
                    this,
                    MainActivity::class.java,
                )
                .putExtra(RecorderSurfaceCenter.EXTRA_START_TOKEN, token)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startActivityAndCollapse(
                PendingIntent.getActivity(
                    this,
                    0,
                    intent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
            )
        } else {
            startActivityAndCollapse(intent)
        }
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }

    private fun surfaces() = (application as CapApplication).services.recorderSurfaces

    private fun render(state: RecorderSurfaceState) {
        val tile = qsTile ?: return
        val now = System.currentTimeMillis()
        tile.state =
            when (state.status) {
                RecorderSurfaceStatus.Live -> Tile.STATE_ACTIVE
                else -> Tile.STATE_INACTIVE
            }
        tile.label =
            when (state.status) {
                RecorderSurfaceStatus.Live -> getString(R.string.widget_recording)
                RecorderSurfaceStatus.Paused -> getString(R.string.tile_paused)
                else -> getString(R.string.tile_cap)
            }
        tile.subtitle =
            when (state.status) {
                RecorderSurfaceStatus.Live,
                RecorderSurfaceStatus.Paused -> recordingClock(state.elapsedMillis(now) / 1000)
                else ->
                    if (state.modeChosen) {
                        when (state.mode) {
                            so.cap.kit.RecorderLaunchMode.INSTANT ->
                                getString(R.string.surface_mode_instant)
                            so.cap.kit.RecorderLaunchMode.STUDIO ->
                                getString(R.string.surface_mode_studio)
                            so.cap.kit.RecorderLaunchMode.SCREENSHOT ->
                                getString(R.string.surface_mode_screenshot)
                        }
                    } else {
                        getString(R.string.tile_subtitle_choose_mode)
                    }
            }
        tile.icon =
            android.graphics.drawable.Icon.createWithResource(
                this,
                when (state.status) {
                    RecorderSurfaceStatus.Live -> CapIcons.Stop
                    RecorderSurfaceStatus.Paused -> CapIcons.Play
                    else -> R.drawable.ic_cap_tile
                },
            )
        tile.updateTile()
    }
}
