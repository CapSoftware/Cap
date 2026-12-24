package so.cap.mobile.services

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.Intent
import android.graphics.drawable.Icon
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import androidx.core.net.toUri
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import so.cap.kit.DeepLink
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.record.RecorderSurfaceState
import so.cap.mobile.features.record.RecorderSurfaceStatus
import so.cap.mobile.features.record.recordingClock

class RecorderTileService : TileService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var listening: Job? = null

    override fun onTileAdded() {
        super.onTileAdded()
        (application as CapApplication).services.firstRun.setTile(true)
    }

    override fun onTileRemoved() {
        (application as CapApplication).services.firstRun.setTile(false)
        super.onTileRemoved()
    }

    override fun onStartListening() {
        super.onStartListening()
        listening?.cancel()
        listening = scope.launch {
            surfaces().state.collectLatest { state ->
                render(state)
                while (state.status == RecorderSurfaceStatus.Live) {
                    delay(1_000 - state.elapsedMillis(System.currentTimeMillis()) % 1_000)
                    render(state)
                }
            }
        }
    }

    override fun onStopListening() {
        listening?.cancel()
        listening = null
        super.onStopListening()
    }

    override fun onClick() {
        super.onClick()
        val state = surfaces().state.value
        val stop =
            if (state.status == RecorderSurfaceStatus.Idle) null
            else stopFromSurface(this, state.mode)
        when {
            stop != null -> stop.send()
            state.status == RecorderSurfaceStatus.Idle -> open(start = true)
            else -> open(start = false)
        }
    }

    @Suppress("DEPRECATION")
    @SuppressLint("StartActivityAndCollapseDeprecated")
    private fun open(start: Boolean) {
        val intent =
            Intent(
                    Intent.ACTION_VIEW,
                    DeepLink.recorderUrl(mode = null, start = start).toUri(),
                    this,
                    if (start) RecorderStartActivity::class.java else MainActivity::class.java,
                )
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startActivityAndCollapse(
                PendingIntent.getActivity(
                    this,
                    if (start) 1 else 0,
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
        tile.state =
            if (state.status == RecorderSurfaceStatus.Idle) Tile.STATE_INACTIVE
            else Tile.STATE_ACTIVE
        tile.label = getString(R.string.tile_cap)
        val clock = recordingClock(state.elapsedMillis(System.currentTimeMillis()) / 1000)
        tile.subtitle =
            when (state.status) {
                RecorderSurfaceStatus.Live -> getString(R.string.tile_live, clock)
                RecorderSurfaceStatus.Paused -> getString(R.string.tile_paused_at, clock)
                RecorderSurfaceStatus.Starting -> getString(R.string.tile_starting)
                RecorderSurfaceStatus.Idle ->
                    getString(RecorderSurfaceAvailability.supported(state.mode).title)
            }
        tile.icon =
            Icon.createWithResource(
                this,
                if (state.status == RecorderSurfaceStatus.Idle) R.drawable.ic_notification
                else CapIcons.Stop,
            )
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            tile.stateDescription = tile.subtitle
        }
        tile.updateTile()
    }
}
