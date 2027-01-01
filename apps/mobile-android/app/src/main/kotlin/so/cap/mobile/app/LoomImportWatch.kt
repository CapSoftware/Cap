package so.cap.mobile.app

import kotlin.time.TimeSource
import kotlinx.coroutines.coroutineScope
import so.cap.kit.CapApi

const val LOOM_IMPORT_FAILED = "The Loom import failed."

suspend fun followLoomImport(
    api: CapApi,
    capId: String,
    show: (LiveState, Boolean) -> Unit,
    clear: () -> Unit,
    timeSource: TimeSource = TimeSource.Monotonic,
) = coroutineScope {
    val live = LiveUpdate(this, timeSource) { state, stale -> show(state, stale) }
    live.update(LiveState(LivePhase.Importing, capId = capId), force = true)
    watchLoomImport(
        api,
        capId,
        progress = { live.update(LiveState(LivePhase.Importing, it, capId = capId)) },
        imported = {
            live.stop()
            show(LiveState(LivePhase.Done, 1.0, capId = capId), false)
        },
        failed = {
            live.stop()
            show(LiveState(LivePhase.Failed, message = LOOM_IMPORT_FAILED, capId = capId), false)
        },
        stopped = {
            live.stop()
            clear()
        },
    )
}
