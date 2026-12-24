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

/** Deletions that are kept outside the app, so that they happen even if it never opens again. */
interface DeletionWork {
    fun schedule(id: CapId)

    fun cancel(id: CapId)

    suspend fun scheduled(): Set<CapId>
}

// Deleting on the server is for good, so the server only hears about it once the chance to undo
// has passed. The same deletion waits as background work a little longer: it only runs if the app
// stopped, or the server couldn't be reached, before this could send it.
class CapDeletions(
    private val api: CapApi,
    private val edits: CapEdits,
    private val scope: CoroutineScope,
    private val libraries: () -> Collection<LibraryModel>,
    private val work: DeletionWork?,
    private val report: (message: String, style: Toast.Style) -> Unit,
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
        hide(ids.keys)
        ids.values.forEach { work?.schedule(it) }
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
        batch.ids.values.forEach { work?.cancel(it) }
        restore(batch.ids.keys)
    }

    suspend fun resume() {
        val left =
            work
                ?.scheduled()
                .orEmpty()
                .filterNot { edits.isHidden(it.rawValue) }
                .associateBy {
                    it.rawValue
                }
        if (left.isEmpty()) return
        hide(left.keys)
        send(Batch(left))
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
        val (postponed, refused) =
            failures.partition { (_, error) -> work != null && error.isRetryable }
        val kept = refused.mapTo(mutableSetOf()) { it.first }
        (batch.ids.keys - kept).forEach { id ->
            edits.deleted(id)
            libraries().forEach { it.remove(id) }
        }
        val waiting = postponed.mapTo(mutableSetOf()) { it.first }
        batch.ids.filterKeys { it !in waiting }.values.forEach { work?.cancel(it) }
        if (kept.isNotEmpty()) restore(kept)
        libraries().toList().forEach { it.saveSnapshot() }
        if (refused.isNotEmpty()) {
            val reason = refused.first().second.description
            report(
                when {
                    batch.ids.size == 1 -> reason
                    kept.size == 1 -> "1 Cap wasn't deleted. $reason"
                    else -> "${kept.size} Caps weren't deleted. $reason"
                },
                Toast.Style.Error,
            )
        } else if (postponed.isNotEmpty()) {
            val links = if (postponed.size == 1) "Its link stops" else "Their links stop"
            report("$links working when Cap can be reached again.", Toast.Style.Info)
        }
    }

    private suspend fun deleteNow(id: CapId): CapApiError? =
        try {
            api.deleteCap(id)
            null
        } catch (failure: CapApiException) {
            failure.error.takeIf { it != CapApiError.NotFound }
        }

    private fun hide(ids: Set<String>) {
        edits.hide(ids)
        libraries().forEach { it.hide(ids) }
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
