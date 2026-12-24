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
import so.cap.mobile.app.PhoneItem

@Immutable
internal class LibraryRows(
    val folders: List<Folder>,
    val caps: List<Pair<CapId, CapSummary>>,
    val onPhone: List<PhoneItem> = emptyList(),
    private val places: Map<String, String> = emptyMap(),
    private val marks: Map<String, List<IntRange>> = emptyMap(),
) {
    val count: Int
        get() = folders.size + caps.size + onPhone.size

    /** The folder a found Cap is in. */
    fun place(cap: CapSummary): String? = places[cap.id]

    fun marks(folder: Folder): List<IntRange> = marks["folder:${folder.id}"].orEmpty()

    fun marks(cap: CapSummary): List<IntRange> = marks["cap:${cap.id}"].orEmpty()

    fun marks(item: PhoneItem): List<IntRange> = marks["phone:${item.id}"].orEmpty()
}

internal class LibraryIndex(
    library: LibraryModel,
    private val untitled: String,
    private val screenshot: String,
    inFolders: List<Pair<Folder, CapSummary>> = emptyList(),
    private val onPhone: List<PhoneItem> = emptyList(),
) {
    private val all = LibraryRows(folders = library.folders, caps = library.caps.identified())
    private val places = inFolders.associate { (folder, cap) -> cap.id to folder.name }
    private val searched by lazy {
        if (inFolders.isEmpty()) all.caps
        else
            library
                .sortedCaps((library.caps + inFolders.map { it.second }).distinctBy { it.id })
                .identified()
    }
    private val names by lazy { all.folders.map { SearchText(it.name) } }
    private val titles by lazy { searched.map { (_, cap) -> named(cap.title) } }
    private val onPhoneNames by lazy {
        onPhone.map { named(if (it.screenshot != null) screenshot else it.video?.title.orEmpty()) }
    }

    private fun named(title: String) = SearchText(title.ifEmpty { untitled })

    fun rows(text: String?): LibraryRows {
        val query = SearchQuery(text.orEmpty())
        if (query.isEmpty) return all
        val marks = mutableMapOf<String, List<IntRange>>()
        fun <T> List<T>.matching(texts: List<SearchText>, key: (T) -> String): List<T> =
            filterIndexed { index, item ->
                val found = texts[index].find(query)
                if (found != null) marks[key(item)] = found
                found != null
            }
        return LibraryRows(
            folders = all.folders.matching(names) { "folder:${it.id}" },
            caps = searched.matching(titles) { (_, cap) -> "cap:${cap.id}" },
            onPhone = onPhone.matching(onPhoneNames) { "phone:${it.id}" },
            places = places,
            marks = marks,
        )
    }

    private fun List<CapSummary>.identified() = mapNotNull { cap ->
        CapId.parse(cap.id)?.let { it to cap }
    }
}

@Immutable
internal class LibraryEntry(
    val id: CapId,
    val cap: CapSummary,
    val stamp: String,
    val isWide: Boolean,
    /** The folder it was found in. */
    val place: String? = null,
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
    place: (CapSummary) -> String? = { null },
): List<LibraryGroup> {
    if (caps.isEmpty()) return emptyList()
    if (!byTime) {
        val entries = caps.map { (id, cap) ->
            LibraryEntry(
                id,
                cap,
                timeline.stamp(cap.createdAt),
                isWide = false,
                place = place(cap),
            )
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
