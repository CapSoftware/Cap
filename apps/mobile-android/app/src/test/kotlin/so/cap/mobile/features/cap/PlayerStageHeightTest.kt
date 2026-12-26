package so.cap.mobile.features.cap

import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PlayerStageHeightTest {
    @Test
    fun aShortStackScrollsThePictureAndControlsWithTheDetails() {
        val limit = capPlayerStageHeight(233.dp, 116.dp, showsPlaybackChrome = true)
        assertEquals(96.dp, scrollingStageHeight(limit, 58.dp))
    }

    @Test
    fun theSeparateViewportMustFitThePicturePaddingAndWholePlayTarget() {
        assertEquals(96.dp, scrollingStageHeight(95.dp, 152.dp))
        assertEquals(96.dp, scrollingStageHeight(96.dp, 151.dp))
        assertNull(scrollingStageHeight(96.dp, 152.dp))
    }

    @Test
    fun aTallStackKeepsItsSeparateScrollingControls() {
        val limit = capPlayerStageHeight(233.dp, 476.dp, showsPlaybackChrome = true)
        assertNull(scrollingStageHeight(limit, 380.dp))
    }

    @Test
    fun theCommentStackScrollsOnlyInTheShortWindowAtTheSameWidth() {
        val width = 233.dp
        fun stage(height: Dp) =
            scrollingStageHeight(
                capPlayerStageHeight(width, height, showsPlaybackChrome = true),
                capStageLimit(width, height, fontScale = 1f, comments = true, widePane = false),
            )

        assertEquals(96.dp, stage(220.dp))
        assertNull(stage(580.dp))
    }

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
