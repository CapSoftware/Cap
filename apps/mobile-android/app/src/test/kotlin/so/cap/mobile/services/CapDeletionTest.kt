package so.cap.mobile.services

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId

class CapDeletionTest {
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
            CapDeletion.Outcome.Retry to 1,
            run(signedIn = owner, failure = CapApiError.MissingSession),
        )
        assertEquals(
            CapDeletion.Outcome.Retry to 1,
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
}
