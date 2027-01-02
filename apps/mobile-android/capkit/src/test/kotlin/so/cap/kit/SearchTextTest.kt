package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SearchTextTest {
    private fun matches(text: String, query: String): List<String>? =
        SearchText(text).find(SearchQuery(query))?.map(text::substring)

    @Test
    fun lettersMatchWithoutCaseOrAccents() {
        assertEquals(listOf("Zürich"), matches("Zürich café", "zurich"))
        assertEquals(listOf("café"), matches("Zürich café", "  CAFE "))
        assertEquals(listOf("cafe"), matches("A cafe", "CAFÉ"))
    }

    @Test
    fun aTitleWrittenWithSeparateAccentsIsMarkedWhole() {
        assertEquals(listOf("cafe\u0301"), matches("My cafe\u0301 tour", "cafe"))
    }

    @Test
    fun everyWordHasToMatchInAnyOrder() {
        assertEquals(listOf("road", "review"), matches("Q4 roadmap review", "review road"))
        assertNull(matches("Q4 roadmap review", "review budget"))
    }

    @Test
    fun touchingMatchesBecomeOneMark() {
        assertEquals(listOf("roadmap"), matches("Q4 roadmap", "road map"))
        assertEquals(listOf("road"), matches("Q4 roadmap", "road oad"))
    }

    @Test
    fun lettersOutsideTheBasicPlaneKeepTheirPlace() {
        assertEquals(listOf("demo"), matches("🎬🎬 demo", "demo"))
        assertEquals(listOf("レビュー"), matches("第3回 デザインレビュー", "レビュー"))
    }

    @Test
    fun anEmptyQueryMatchesWithNothingMarked() {
        assertTrue(SearchQuery("   ").isEmpty)
        assertEquals(emptyList<String>(), matches("Anything", "  "))
    }

    @Test
    fun recentSearchesKeepTheNewestFirstWithoutRepeats() {
        var recent = emptyList<String>()
        for (query in listOf("roadmap", "launch", " Roadmap ", "x", "")) {
            recent = RecentSearches.adding(query, recent)
        }

        assertEquals(listOf("Roadmap", "launch"), recent)
        repeat(RecentSearches.LIMIT + 2) { recent = RecentSearches.adding("query $it", recent) }
        assertEquals(RecentSearches.LIMIT, recent.size)
    }
}
