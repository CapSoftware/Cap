package so.cap.mobile.features.home

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue

@Stable
internal class LibrarySelection(ids: Set<String> = emptySet(), isActive: Boolean = false) {
    private class Sweep(val anchor: String, val before: Set<String>, val adds: Boolean)

    var ids by mutableStateOf(ids)
        private set

    var isActive by mutableStateOf(isActive)
        private set

    private var sweep: Sweep? = null

    val isSweeping: Boolean
        get() = sweep != null

    fun begin() {
        isActive = true
    }

    fun toggle(id: String) {
        ids = if (id in ids) ids - id else ids + id
        isActive = true
    }

    fun startSweep(id: String) {
        sweep = Sweep(id, ids, adds = id !in ids)
        ids = if (id in ids) ids - id else ids + id
        isActive = true
    }

    fun sweepTo(id: String, order: List<String>): Boolean {
        val current = sweep ?: return false
        val from = order.indexOf(current.anchor)
        val to = order.indexOf(id)
        if (from < 0 || to < 0) return false
        val range = order.subList(minOf(from, to), maxOf(from, to) + 1).toSet()
        val next = if (current.adds) current.before + range else current.before - range
        if (next == ids) return false
        ids = next
        return true
    }

    fun endSweep() {
        sweep = null
    }

    fun selectAll(order: List<String>) {
        ids = order.toSet()
        isActive = true
    }

    fun keepOnly(existing: Set<String>) {
        if (!existing.containsAll(ids)) ids = ids intersect existing
    }

    fun clear() {
        sweep = null
        ids = emptySet()
        isActive = false
    }

    companion object {
        val Saver =
            listSaver<LibrarySelection, String>(
                save = { listOf(it.isActive.toString()) + it.ids },
                restore = { LibrarySelection(it.drop(1).toSet(), it.first().toBoolean()) },
            )
    }
}

@Composable
internal fun rememberLibrarySelection(): LibrarySelection =
    rememberSaveable(saver = LibrarySelection.Saver) { LibrarySelection() }
