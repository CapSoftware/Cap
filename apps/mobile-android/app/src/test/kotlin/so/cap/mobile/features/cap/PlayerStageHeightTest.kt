package so.cap.mobile.features.cap

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Test

class PlayerStageHeightTest {
    @Test
    fun aPortraitPhoneKeepsTheDesignedStageHeight() {
        assertEquals(360.dp, capPlayerStageHeight(412.dp, 870.dp, showsPlaybackChrome = true))
    }

    @Test
    fun aShortWindowLeavesRoomForThePlaybackControlsAndTitle() {
        assertEquals(62.dp, capPlayerStageHeight(860.dp, 286.dp, showsPlaybackChrome = true))
    }

    @Test
    fun aShortPortraitWindowLeavesRoomForTheMarkersControlsAndComments() {
        assertEquals(156.dp, capPlayerStageHeight(360.dp, 380.dp, showsPlaybackChrome = true))
    }

    @Test
    fun thePinnedTranscriptSearchLeavesRoomForTranscriptLines() {
        assertEquals(
            100.dp,
            capPlayerStageHeight(
                360.dp,
                380.dp,
                showsPlaybackChrome = true,
                pinsTranscriptSearch = true,
            ),
        )
    }

    @Test
    fun aWindowTooShortForTheStageStillKeepsTheControlsInReach() {
        assertEquals(0.dp, capPlayerStageHeight(860.dp, 150.dp, showsPlaybackChrome = true))
    }

    @Test
    fun aScrollingColumnDoesNotReserveDetailHeightBelowThePlayer() {
        assertEquals(
            158.dp,
            capPlayerStageHeight(
                860.dp,
                286.dp,
                showsPlaybackChrome = true,
                reservesDetailHeight = false,
                minimumHeight = 120.dp,
            ),
        )
    }

    @Test
    fun aScrollingColumnKeepsAUsableStageWhenTheWindowIsShorterStill() {
        assertEquals(
            120.dp,
            capPlayerStageHeight(
                860.dp,
                150.dp,
                showsPlaybackChrome = true,
                reservesDetailHeight = false,
                minimumHeight = 120.dp,
            ),
        )
    }
}
