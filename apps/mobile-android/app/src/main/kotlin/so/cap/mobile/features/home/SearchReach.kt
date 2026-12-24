package so.cap.mobile.features.home

import androidx.compose.runtime.Stable
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import so.cap.kit.CapApiError
import so.cap.kit.CapSummary
import so.cap.kit.Folder
import so.cap.mobile.app.LibraryModel

/**
 * What a search looks through: a library and the Caps in its folders. Cap has no search of its own
 * and lists each folder apart, so the folders are read as soon as the search opens.
 */
@Stable
internal class SearchReach(
    private val library: LibraryModel,
    private val folders: List<Pair<Folder, LibraryModel>>,
) {
    private val all = listOf(library) + folders.map { it.second }

    val inFolders: List<Pair<Folder, CapSummary>>
        get() = folders.flatMap { (folder, model) -> model.caps.map { folder to it } }

    val hasMore: Boolean
        get() = all.any { it.hasMore }

    val isLoadingMore: Boolean
        get() = all.any { it.isLoadingMore }

    val isRefreshing: Boolean
        get() = all.any { it.refreshing }

    val loadMoreError: CapApiError?
        get() = all.firstNotNullOfOrNull { it.loadMoreError }

    val isOffline: Boolean
        get() = library.refreshError != null

    suspend fun readFolders() = coroutineScope {
        val permits = Semaphore(AT_ONCE)
        folders.forEach { (folder, model) ->
            launch { permits.withPermit { model.prefetch(folder.videoCount)?.join() } }
        }
    }

    fun loadMore(): List<Job> = all.mapNotNull { it.loadMoreForSearch() }

    private companion object {
        const val AT_ONCE = 4
    }
}
