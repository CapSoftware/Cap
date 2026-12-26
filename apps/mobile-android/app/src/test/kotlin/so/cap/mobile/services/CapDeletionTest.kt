package so.cap.mobile.services

import java.time.Instant
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.PendingDeletions

class CapDeletionTest {
    @get:Rule val folder = TemporaryFolder()

    private val capId = checkNotNull(CapId.parse("abcdefghijklmno"))
    private val owner = "user_owner"

    private fun run(
        signedIn: String?,
        failure: CapApiError? = null,
    ): Pair<CapDeletion.Outcome, Int> {
        var deletes = 0
        val deletion =
            CapDeletion(signedIn = { signedIn }) {
                deletes++
                failure?.let { throw CapApiException(it) }
            }
        return runBlocking { deletion.run(capId, owner) } to deletes
    }

    @Test
    fun aDeletionWaitsWhileNobodyIsSignedIn() {
        assertEquals(CapDeletion.Outcome.Retry to 0, run(signedIn = null))
    }

    @Test
    fun anotherAccountNeverSendsTheOwnersDeletion() {
        assertEquals(CapDeletion.Outcome.Retry to 0, run(signedIn = "user_other"))
    }

    @Test
    fun theOwnerDeletesTheCap() {
        assertEquals(CapDeletion.Outcome.Done to 1, run(signedIn = owner))
    }

    @Test
    fun losingTheSessionDuringTheRequestKeepsTheDeletion() {
        assertEquals(
            CapDeletion.Outcome.Wait to 1,
            run(signedIn = owner, failure = CapApiError.MissingSession),
        )
        assertEquals(
            CapDeletion.Outcome.Wait to 1,
            run(signedIn = owner, failure = CapApiError.Unauthorized),
        )
    }

    @Test
    fun aCapAlreadyGoneCountsAsDeleted() {
        assertEquals(
            CapDeletion.Outcome.Done to 1,
            run(signedIn = owner, failure = CapApiError.NotFound),
        )
    }

    @Test
    fun aRefusedDeletionStops() {
        assertEquals(
            CapDeletion.Outcome.Failed to 1,
            run(signedIn = owner, failure = CapApiError.Forbidden),
        )
    }

    private val now = Instant.parse("2026-12-24T08:00:00Z")
    private val capIds = ('a'..'e').map { it.toString().repeat(15) }
    private val kept by lazy { PendingDeletions(folder.root.resolve("deletions.json")) }
    private val asked = mutableListOf<String>()

    private fun runAll(
        signedIn: String? = owner,
        answers: Map<String, CapApiError> = emptyMap(),
        meanwhile: (String) -> Unit = {},
    ): Boolean {
        val deletion =
            CapDeletion(signedIn = { signedIn }) { id ->
                asked += id.rawValue
                meanwhile(id.rawValue)
                answers[id.rawValue]?.let { throw CapApiException(it) }
            }
        return runBlocking { deletion.runAll(kept, now) }
    }

    @Test
    fun oneRunSendsEveryDeletionThatIsDue() {
        kept.add(capIds.take(3), owner, now)
        kept.add(capIds.drop(3), owner, now.plusSeconds(1))

        assertFalse(runAll())

        assertEquals(capIds.take(3), asked)
        assertEquals(capIds.drop(3), kept.records.map { it.capId })
    }

    @Test
    fun aCapTheServerCannotDeleteYetDoesNotHoldUpTheOthers() {
        kept.add(capIds, owner, now)

        val finished =
            runAll(
                answers =
                    mapOf(capIds[0] to CapApiError.Server(500), capIds[1] to CapApiError.Forbidden)
            )

        assertFalse(finished)
        assertEquals(capIds, asked)
        assertEquals(listOf(capIds[0]), kept.records.map { it.capId })
        assertTrue(runAll())
    }

    @Test
    fun aLostConnectionKeepsEverythingThatIsLeft() {
        for (lost in listOf(CapApiError.Offline, CapApiError.TimedOut, CapApiError.Cancelled)) {
            kept.remove(capIds)
            kept.add(capIds, owner, now)
            asked.clear()

            assertFalse(runAll(answers = mapOf(capIds[1] to lost)))

            assertEquals(capIds.take(2), asked)
            assertEquals(capIds.drop(1), kept.records.map { it.capId })
        }
    }

    @Test
    fun oneAccountsDeletionsWaitWhileAnotherIsSignedIn() {
        kept.add(capIds.take(2), "user_other", now)
        kept.add(capIds.drop(2), owner, now)

        assertFalse(runAll())

        assertEquals(capIds.drop(2), asked)
        assertEquals(capIds.take(2), kept.records.map { it.capId })
    }

    @Test
    fun aDeletionUndoneDuringTheRunIsNotSent() {
        kept.add(capIds, owner, now)

        assertTrue(runAll(meanwhile = { kept.remove(listOf(capIds[4])) }))

        assertEquals(capIds.take(4), asked)
    }
}
