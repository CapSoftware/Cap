package so.cap.mobile.app

import android.content.res.Resources
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.mobile.services.message

internal class NoticeSlot {
    var owner: String? = null
        private set

    fun claim(jobId: String, capturing: Boolean): Boolean {
        if (capturing) {
            owner = null
            return false
        }
        if (owner == null) owner = jobId
        return owner == jobId
    }

    fun release(jobId: String): Boolean {
        if (owner != jobId) return false
        owner = null
        return true
    }
}

class RecordingNotices(
    private val notifications: Notifications,
    private val capturing: () -> Boolean,
    private val onScreen: () -> Boolean,
    private val resources: Resources,
) {
    private val slot = NoticeSlot()
    private val lives = mutableMapOf<String, LiveUpdate>()

    fun follow(scope: CoroutineScope, feed: RecordingUploadFeed) {
        scope.launch { feed.updates().collect { show(scope, it) } }
    }

    private suspend fun show(scope: CoroutineScope, update: RecordingUploadUpdate) {
        val state = update.state
        if (state != null && state.isActive) {
            lives
                .getOrPut(update.jobId) {
                    LiveUpdate(scope) { latest, stale -> showActive(update, latest, stale) }
                }
                .update(state)
            return
        }
        lives.remove(update.jobId)?.stop()
        val finished = update.capId ?: update.jobId
        if (state == null) {
            notifications.cancel(finished)
            return release(update.jobId)
        }
        if (state.phase == LivePhase.Done && state.artKey != null) {
            withContext(Dispatchers.IO) { notifications.art.share(state.artKey, finished) }
        }
        if (state.phase == LivePhase.Failed || !onScreen()) {
            notifications.post(
                finished,
                notifications.upload(
                    update.title,
                    LiveKind.Recording,
                    state,
                    stale = false,
                    failed =
                        FailedRecording(update.jobId, update.canRetry).takeIf {
                            state.phase == LivePhase.Failed
                        },
                    ending = ending(update),
                ),
            )
        }
        // Without a Cap the news stands where the progress did.
        if (finished != update.jobId || (state.phase != LivePhase.Failed && onScreen())) {
            notifications.cancel(update.jobId)
        }
        release(update.jobId)
    }

    private fun ending(update: RecordingUploadUpdate): String? =
        update.cut?.message(resources, update.seconds)

    private fun release(jobId: String) {
        if (slot.release(jobId)) notifications.cancel(Notifications.CAPTURE)
    }

    private fun showActive(update: RecordingUploadUpdate, state: LiveState, stale: Boolean) {
        val notice =
            notifications.upload(
                update.title,
                LiveKind.Recording,
                state,
                stale,
                ending = ending(update),
            )
        if (slot.claim(update.jobId, capturing())) {
            notifications.post(Notifications.CAPTURE, notice)
            notifications.cancel(update.jobId)
        } else {
            notifications.post(update.jobId, notice)
        }
    }
}
