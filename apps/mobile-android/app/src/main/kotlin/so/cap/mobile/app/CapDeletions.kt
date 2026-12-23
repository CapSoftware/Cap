package so.cap.mobile.app

import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.CapSummary

// Deleting on the server is for good, so the server only hears about it once the chance to undo
// has passed. If the app stops before then, nothing is lost and the Caps are back at next launch.
class CapDeletions(
    private val api: CapApi,
    private val edits: CapEdits,
    private val scope: CoroutineScope,
    private val libraries: () -> Collection<LibraryModel>,
    private val report: (String) -> Unit,
) {
    private class Batch(val ids: Map<String, CapId>) {
        var countdown: Job? = null
    }

    private var waiting: Batch? = null

    fun delete(caps: List<CapSummary>): Boolean {
        finish()
        val ids =
            caps
                .mapNotNull { cap -> CapId.parse(cap.id)?.let { cap.id to it } }
                .filterNot { (id, _) -> edits.isHidden(id) }
                .toMap()
        if (ids.isEmpty()) return false
        edits.hide(ids.keys)
        libraries().forEach { it.hide(ids.keys) }
        val batch = Batch(ids)
        waiting = batch
        batch.countdown = scope.launch {
            delay(UNDO_WINDOW)
            if (waiting === batch) {
                waiting = null
                send(batch)
            }
        }
        return true
    }

    fun undo() {
        val batch = waiting ?: return
        waiting = null
        batch.countdown?.cancel()
        restore(batch.ids.keys)
    }

    fun finish(): Job? {
        val batch = waiting ?: return null
        waiting = null
        batch.countdown?.cancel()
        return scope.launch { send(batch) }
    }

    private suspend fun send(batch: Batch) {
        val permits = Semaphore(AT_ONCE)
        val failures =
            batch.ids
                .map { (id, capId) ->
                    scope.async { permits.withPermit { deleteNow(capId)?.let { id to it } } }
                }
                .awaitAll()
                .filterNotNull()
        val refused = failures.mapTo(mutableSetOf()) { it.first }
        (batch.ids.keys - refused).forEach { id ->
            edits.deleted(id)
            libraries().forEach { it.remove(id) }
        }
        libraries().toList().forEach { it.saveSnapshot() }
        if (refused.isEmpty()) return
        restore(refused)
        val reason = failures.first().second.description
        report(
            when {
                batch.ids.size == 1 -> reason
                refused.size == 1 -> "1 Cap wasn't deleted. $reason"
                else -> "${refused.size} Caps weren't deleted. $reason"
            }
        )
    }

    private suspend fun deleteNow(id: CapId): CapApiError? =
        try {
            api.deleteCap(id)
            null
        } catch (failure: CapApiException) {
            failure.error.takeIf { it != CapApiError.NotFound }
        }

    private fun restore(ids: Set<String>) {
        edits.show(ids)
        libraries().forEach { it.restore(ids) }
    }

    companion object {
        val UNDO_WINDOW = ToastCenter.ACTION_DURATION + 400.milliseconds
        private const val AT_ONCE = 4
    }
}
