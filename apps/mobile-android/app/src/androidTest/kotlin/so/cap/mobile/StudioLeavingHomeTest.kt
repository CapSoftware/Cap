package so.cap.mobile

import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.features.record.studioIsLeaving
import so.cap.mobile.services.StudioRecordingState

class StudioLeavingHomeTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    private var state by mutableStateOf<StudioRecordingState>(StudioRecordingState.Idle)
    private var current by mutableStateOf(true)
    private var leaving = false

    @Test
    fun homeKeepsTheRecordedTimeUntilItsEditorHasCoveredItAndRestsWhenItCloses() {
        compose.setContent { leaving = studioIsLeaving(state, current) }
        assertLeaving("Nothing is being recorded", false)

        state = StudioRecordingState.Saving
        assertLeaving("It is being saved", true)

        state = StudioRecordingState.Saved("project")
        assertLeaving("Its editor is about to open", true)

        current = false
        state = StudioRecordingState.Idle
        assertLeaving("Its editor is on its way up", true)

        current = true
        assertLeaving("Its editor was closed", false)
    }

    private fun assertLeaving(moment: String, expected: Boolean) {
        compose.waitForIdle()
        assertEquals(moment, expected, leaving)
    }
}
