package so.cap.mobile.features.home

import java.text.Normalizer
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.Folder
import so.cap.mobile.app.LibraryModel

internal class LibraryRows(
    val folders: List<Folder>,
    val caps: List<Pair<CapId, CapSummary>>,
) {
    val count: Int
        get() = folders.size + caps.size
}

internal class LibraryIndex(library: LibraryModel, untitled: String) {
    private val all =
        LibraryRows(
            folders = library.folders,
            caps = library.caps.mapNotNull { cap -> CapId.parse(cap.id)?.let { it to cap } },
        )
    private val names by lazy { all.folders.map { it.name.folded() } }
    private val titles by lazy { all.caps.map { it.second.title.ifEmpty { untitled }.folded() } }

    fun rows(query: String?): LibraryRows {
        val term = query.orEmpty().trim().folded()
        if (term.isEmpty()) return all
        return LibraryRows(
            folders =
                all.folders.filterIndexed { index, _ ->
                    names[index].contains(term, ignoreCase = true)
                },
            caps =
                all.caps.filterIndexed { index, _ ->
                    titles[index].contains(term, ignoreCase = true)
                },
        )
    }
}

private val marks = Regex("\\p{Mn}+")

private fun String.folded() = Normalizer.normalize(this, Normalizer.Form.NFD).replace(marks, "")
