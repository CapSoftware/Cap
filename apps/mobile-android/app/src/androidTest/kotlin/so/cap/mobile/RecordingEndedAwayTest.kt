package so.cap.mobile

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.lifecycle.Lifecycle
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.features.record.recordingsEndedAway
import so.cap.mobile.services.LiveRecording
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.RecordingEnd
import so.cap.mobile.services.RecordingKind

class RecordingEndedAwayTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    private var live: LiveRecording? = null
    private var ended = 0

    @After
    fun putAway() {
        live?.let(LiveRecordings::drop)
        LiveRecordings.seen()
    }

    @Test
    fun homeStartsAfreshOnlyWhenARecordingEndedWhileCapWasAway() {
        compose.setContent { ended = recordingsEndedAway() }
        val recording = LiveRecordings.begin(RecordingKind.INSTANT).also { live = it }

        leaveAndReturn {}
        assertEquals("It is still recording", 0, ended)

        leaveAndReturn { LiveRecordings.end(recording, RecordingEnd.STOPPED, kept = true) }
        assertEquals("It was stopped outside Cap", 1, ended)

        leaveAndReturn {}
        assertEquals("Nothing was being recorded", 1, ended)
    }

    @Test
    fun aRecordingThatEndsInFrontOfYouKeepsItsMotion() {
        compose.setContent { ended = recordingsEndedAway() }
        val recording = LiveRecordings.begin(RecordingKind.INSTANT).also { live = it }

        LiveRecordings.end(recording, RecordingEnd.STOPPED, kept = true)
        leaveAndReturn {}

        assertEquals(0, ended)
    }

    private fun leaveAndReturn(meanwhile: () -> Unit) {
        compose.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        meanwhile()
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        compose.waitForIdle()
    }
}
