package so.cap.mobile.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import so.cap.kit.RecentSearches
import so.cap.kit.SnapshotCache

enum class LibraryLayout {
    GRID,
    LIST;

    val other: LibraryLayout
        get() = if (this == GRID) LIST else GRID
}

class LibraryPreferences(
    private val cache: SnapshotCache,
    private val userId: String,
    private val scope: CoroutineScope,
) {
    @Serializable
    private data class Saved(
        val layout: LibraryLayout = LibraryLayout.GRID,
        val searches: List<String> = emptyList(),
    )

    private var saved by mutableStateOf(Saved())
    private var changed = false

    val layout: LibraryLayout
        get() = saved.layout

    val searches: List<String>
        get() = saved.searches

    internal suspend fun restore() {
        val remembered = cache.read(Saved.serializer(), userId, KEY) ?: return
        if (!changed) saved = remembered
    }

    fun show(layout: LibraryLayout): Job? = save(saved.copy(layout = layout))

    fun remember(search: String): Job? =
        save(saved.copy(searches = RecentSearches.adding(search, saved.searches)))

    fun forgetSearches(): Job? = save(saved.copy(searches = emptyList()))

    private fun save(next: Saved): Job? {
        if (next == saved) return null
        saved = next
        changed = true
        return scope.launch { cache.write(Saved.serializer(), next, userId, KEY) }
    }

    private companion object {
        const val KEY = "library-preferences"
    }
}
