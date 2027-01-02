package so.cap.kit

import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import org.junit.Assert.assertEquals
import org.junit.Test

class PermissionMemoryTest {
    private fun PermissionMemory.refused(
        rationale: Pair<Boolean, Boolean>,
        answeredIn: Duration = 2.seconds,
    ) = afterRefusal(rationale.first, rationale.second, answeredIn)

    @Test
    fun denyingOnceCanBeAskedAgainAndDenyingTwiceCannot() {
        val once = PermissionMemory.Fresh.refused(false to true)
        assertEquals(PermissionMemory.Denied, once)
        assertEquals(PermissionMemory.Blocked, once.refused(true to false))
    }

    @Test
    fun aDismissedDialogCanBeAskedForAgain() {
        assertEquals(PermissionMemory.Dismissed, PermissionMemory.Fresh.refused(false to false))
        assertEquals(PermissionMemory.Denied, PermissionMemory.Denied.refused(true to true))
    }

    @Test
    fun aRefusalWithNoTimeToAnswerMeansNoDialogWasShown() {
        assertEquals(
            PermissionMemory.Blocked,
            PermissionMemory.Fresh.refused(false to false, answeredIn = 90.milliseconds),
        )
    }

    @Test
    fun aSecondUnexplainedRefusalIsTreatedAsBlocked() {
        assertEquals(
            PermissionMemory.Blocked,
            PermissionMemory.Dismissed.refused(false to false),
        )
    }

    @Test
    fun androidOfferingToExplainAgainUnblocks() {
        assertEquals(PermissionMemory.Denied, PermissionMemory.Blocked.refused(false to true))
    }
}
