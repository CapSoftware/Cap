package so.cap.mobile.features.home

import java.time.Instant
import java.time.YearMonth
import java.time.ZoneOffset
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.LibraryPeriod
import so.cap.kit.LibraryTimeline
import so.cap.mobile.app.Samples

class LibraryListingTest {
    private val timeline =
        LibraryTimeline(Instant.parse("2026-12-23T12:00:00Z"), ZoneOffset.UTC, Locale.UK)

    private fun cap(id: String, created: String): Pair<CapId, CapSummary> =
        checkNotNull(CapId.parse(id)) to
            Samples.decodedCap(id).copy(createdAt = Instant.parse(created))

    private val caps =
        listOf(
            cap("a", "2026-12-23T09:00:00Z"),
            cap("b", "2026-12-23T08:00:00Z"),
            cap("c", "2026-12-22T08:00:00Z"),
            cap("d", "2026-11-02T08:00:00Z"),
            cap("e", "2026-11-01T08:00:00Z"),
            cap("f", "2026-11-01T07:00:00Z"),
        )

    private fun groups(byTime: Boolean = true, pairs: Boolean = true, finished: Boolean = true) =
        libraryGroups(caps, timeline, byTime, pairs, finished)

    private fun List<LibraryGroup>.wide() = flatMap {
        it.entries
    }
        .filter { it.isWide }
        .map { it.cap.id }

    @Test
    fun capsAreGroupedInTheOrderTheyArrive() {
        val groups = groups()

        assertEquals(
            listOf(
                LibraryPeriod.Today,
                LibraryPeriod.Yesterday,
                LibraryPeriod.Month(YearMonth.of(2026, 11)),
            ),
            groups.map { it.period },
        )
        assertEquals(listOf(null, null, "November"), groups.map { it.name })
        assertEquals(listOf("09:00", "08:00"), groups.first().entries.map { it.stamp })
        assertEquals("2 Nov", groups.last().entries.first().stamp)
    }

    @Test
    fun theNewestCapLeadsAndNoFinishedGroupEndsBesideAHole() {
        assertEquals(listOf("a", "b", "c", "d"), groups().wide())
        assertEquals(listOf("a", "b", "c"), groups(finished = false).wide())
        assertEquals(emptyList<String>(), groups(pairs = false).wide())
    }

    @Test
    fun withoutTimeThereIsOneGroupAndTheStampSaysTheDay() {
        val group = groups(byTime = false).single()

        assertNull(group.period)
        assertEquals(
            listOf("Today", "Today", "Yesterday", "2 Nov", "1 Nov", "1 Nov"),
            group.entries.map { it.stamp },
        )
        assertEquals(emptyList<String>(), listOf(group).wide())
    }

    @Test
    fun anEntrySaysItsPlaceApartFromItsDay() {
        val entries =
            libraryGroups(
                    caps,
                    timeline,
                    byTime = false,
                    pairs = false,
                    finished = true,
                    place = { cap -> "Onboarding".takeIf { cap.id == "c" } },
                )
                .single()
                .entries

        assertEquals("Onboarding", entries[2].place)
        assertEquals("Yesterday", entries[2].stamp)
        assertNull(entries.first().place)
    }

    @Test
    fun anEmptyLibraryHasNoGroups() {
        assertEquals(0, libraryGroups(emptyList(), timeline, true, true, true).size)
    }
}
