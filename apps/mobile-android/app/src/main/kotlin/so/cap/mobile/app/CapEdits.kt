package so.cap.mobile.app

import so.cap.kit.CapSummary

class CapEdits(private val onDeleted: (String) -> Unit = {}) {
    private class Visibility(var server: Boolean) {
        val pending = sortedMapOf<Int, Boolean>()
        var saved = 0
    }

    private val visibility = mutableMapOf<String, Visibility>()
    private val settled = mutableMapOf<String, Pair<Int, Boolean>>()
    private val deleted = mutableSetOf<String>()
    private val hidden = mutableSetOf<String>()

    var stamp = 0
        private set

    fun shown(caps: List<CapSummary>, asked: Int): List<CapSummary> =
        caps
            .filter { it.id !in deleted && it.id !in hidden }
            .map { cap ->
                val pending = visibility[cap.id]?.pending
                val isPublic =
                    if (pending != null) {
                        pending[pending.lastKey()]
                    } else {
                        settled[cap.id]?.takeIf { it.first > asked }?.second
                    }
                if (isPublic == null) cap else cap.copy(isPublic = isPublic)
            }

    fun beginVisibility(cap: CapSummary, wanted: Boolean): Int {
        stamp += 1
        visibility.getOrPut(cap.id) { Visibility(cap.isPublic) }.pending[stamp] = wanted
        return stamp
    }

    fun visibilitySaved(id: String, token: Int, isPublic: Boolean): Boolean {
        val state = finish(id, token) ?: return false
        state.saved = token
        state.server = isPublic
        stamp += 1
        settled[id] = stamp to isPublic
        return state.pending.isEmpty() || state.pending.lastKey() < token
    }

    fun visibilityFailed(id: String, token: Int, server: Boolean? = null): Boolean? {
        val state = finish(id, token) ?: return null
        if (server != null) state.server = server
        if (state.pending.isEmpty()) return state.server
        val newest = state.pending.lastKey()
        return state.pending[newest].takeIf { newest < token }
    }

    private fun finish(id: String, token: Int): Visibility? {
        val state = visibility[id] ?: return null
        state.pending.remove(token)
        if (state.pending.isEmpty()) visibility.remove(id)
        return state.takeIf { token > it.saved }
    }

    fun latestVisibility(id: String): Boolean? =
        visibility[id]?.pending?.let { it[it.lastKey()] } ?: settled[id]?.second

    fun hide(ids: Set<String>) {
        hidden += ids
    }

    fun show(ids: Set<String>) {
        hidden -= ids
    }

    fun isHidden(id: String): Boolean = id in hidden

    fun deleted(id: String) {
        deleted += id
        hidden -= id
        onDeleted(id)
    }
}
