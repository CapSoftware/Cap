package so.cap.kit

import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class PendingDeletionsTest {
    @get:Rule val folder = TemporaryFolder()

    private val file by lazy { folder.root.resolve("deletions.json") }
    private val now = Instant.parse("2026-12-24T08:00:00Z")

    @Test
    fun theNextStartStillKnowsEveryDeletion() {
        val kept = PendingDeletions(file)
        kept.add(List(120) { "cap$it" }, "owner", now)
        kept.remove(listOf("cap0", "cap1"))

        val next = PendingDeletions(file).records

        assertEquals(List(118) { "cap${it + 2}" }, next.map { it.capId })
        assertEquals(PendingDeletion("cap2", "owner", now), next.first())
    }

    @Test
    fun askingAgainNeverPutsADeletionOff() {
        val kept = PendingDeletions(file)
        kept.add(listOf("a", "b"), "owner", now)

        kept.add(listOf("a"), "owner", now.plusSeconds(25))
        kept.add(listOf("b"), "owner", now.minusSeconds(25))

        assertEquals(listOf(now, now.minusSeconds(25)), kept.records.map { it.dueAt })
    }

    @Test
    fun aListThatCannotBeReadStartsAgain() {
        file.writeText("not a list")
        val kept = PendingDeletions(file)

        assertEquals(emptyList<PendingDeletion>(), kept.records)
        kept.add(listOf("a"), "owner", now)
        assertTrue("a" in PendingDeletions(file))
    }

    @Test
    fun aListThatCannotBeSavedHoldsForAsLongAsCapRuns() {
        val kept = PendingDeletions(folder.root.resolve("gone/deletions.json"))

        kept.add(listOf("a"), "owner", now)

        assertTrue("a" in kept)
        kept.remove(listOf("a"))
        assertFalse("a" in kept)
    }
}
