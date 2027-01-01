package so.cap.mobile.app

import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.RecorderLaunchMode

class RecorderSurfaceCenterTest {
    @get:Rule val folder = TemporaryFolder()

    private var now = 1_000L

    private fun checkStarts(test: RecorderSurfaceCenter.() -> Unit) = runBlocking {
        val capture = CapturePreferences(folder.root.resolve("capture.preferences_pb"))
        RecorderSurfaceCenter(capture, this, now = { now }, screen = flowOf(null)).test()
    }

    @Test
    fun aTileStartRequiresAPendingRequest() = checkStarts {
        assertFalse(claimStart(null, null))
        assertFalse(claimStart("unknown", null))
    }

    @Test
    fun aTileStartWithoutAModeCanOnlyBeClaimedOnce() = checkStarts {
        val token = prepareStart(null)
        assertTrue(claimStart(token, null))
        assertFalse(claimStart(token, null))
    }

    @Test
    fun aWidgetStartOnlyAppliesToItsRequestedMode() = checkStarts {
        val instant = RecorderLaunchMode.INSTANT
        val token = prepareStart(instant)
        assertFalse(claimStart(token, null))
        assertFalse(claimStart(token, instant))
        assertTrue(claimStart(prepareStart(instant), instant))
    }

    @Test
    fun anUndeliveredStartExpiresAfterAMinute() = checkStarts {
        val token = prepareStart(null)
        now += 60_000L
        assertFalse(claimStart(token, null))
        assertTrue(claimStart(prepareStart(null), null))
    }
}
