package so.cap.mobile.features.home

import androidx.compose.runtime.Immutable
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.Folder
import so.cap.kit.LibraryPeriod
import so.cap.kit.LibraryTimeline
import so.cap.kit.SearchQuery
import so.cap.kit.SearchText
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.LibrarySort

@Immutable
internal class LibraryRows(
    val folders: List<Folder>,
    val caps: List<Pair<CapId, CapSummary>>,
    private val marks: Map<String, List<IntRange>> = emptyMap(),
) {
    val count: Int
        get() = folders.size + caps.size

    fun marks(folder: Folder): List<IntRange> = marks["folder:${folder.id}"].orEmpty()

    fun marks(cap: CapSummary): List<IntRange> = marks["cap:${cap.id}"].orEmpty()
}

internal class LibraryIndex(library: LibraryModel, untitled: String) {
    private val all =
        LibraryRows(
            folders = library.folders,
            caps = library.caps.mapNotNull { cap -> CapId.parse(cap.id)?.let { it to cap } },
        )
    private val names by lazy { all.folders.map { SearchText(it.name) } }
    private val titles by lazy { all.caps.map { SearchText(it.second.title.ifEmpty { untitled }) } }

    fun rows(text: String?): LibraryRows {
        val query = SearchQuery(text.orEmpty())
        if (query.isEmpty) return all
        val marks = mutableMapOf<String, List<IntRange>>()
        return LibraryRows(
            folders =
                all.folders.filterIndexed { index, folder ->
                    val found = names[index].find(query)
                    if (found != null) marks["folder:${folder.id}"] = found
                    found != null
                },
            caps =
                all.caps.filterIndexed { index, (_, cap) ->
                    val found = titles[index].find(query)
                    if (found != null) marks["cap:${cap.id}"] = found
                    found != null
                },
            marks = marks,
        )
    }
}

@Immutable
internal class LibraryEntry(
    val id: CapId,
    val cap: CapSummary,
    val stamp: String,
    val isWide: Boolean,
) {
    val key: String
        get() = "cap:${cap.id}"
}

@Immutable
internal class LibraryGroup(
    val period: LibraryPeriod?,
    val name: String?,
    val entries: List<LibraryEntry>,
)

internal val LibrarySort.isByTime: Boolean
    get() = this == LibrarySort.NEWEST || this == LibrarySort.OLDEST

internal fun libraryGroups(
    caps: List<Pair<CapId, CapSummary>>,
    timeline: LibraryTimeline,
    byTime: Boolean,
    pairs: Boolean,
    finished: Boolean,
    joinsRecent: Boolean = false,
): List<LibraryGroup> {
    if (caps.isEmpty()) return emptyList()
    if (!byTime) {
        val entries = caps.map { (id, cap) ->
            LibraryEntry(id, cap, timeline.stamp(cap.createdAt), isWide = false)
        }
        return listOf(LibraryGroup(period = null, name = null, entries))
    }
    val exact = caps.groupBy { (_, cap) -> timeline.period(cap.createdAt) }
    // Across a wide screen, a day with one Cap would leave most of its row empty.
    val joins = joinsRecent && exact.keys.count { it !is LibraryPeriod.Month } > 1
    val periods =
        if (!joins) exact
        else
            caps.groupBy { (_, cap) ->
                timeline.period(cap.createdAt).let {
                    it as? LibraryPeriod.Month ?: LibraryPeriod.Recent
                }
            }
    val last = periods.keys.last()
    return periods.map { (period, members) ->
        val wide =
            if (pairs) {
                LibraryTimeline.widePictures(
                    count = members.size,
                    leads = period == periods.keys.first(),
                    finished = finished || period != last,
                )
            } else {
                emptySet()
            }
        LibraryGroup(
            period = period,
            name = (period as? LibraryPeriod.Month)?.let { timeline.monthName(it.month) },
            entries =
                members.mapIndexed { index, (id, cap) ->
                    LibraryEntry(
                        id,
                        cap,
                        stamp = timeline.stampUnder(period, cap.createdAt),
                        isWide = index in wide,
                    )
                },
        )
    }
}
