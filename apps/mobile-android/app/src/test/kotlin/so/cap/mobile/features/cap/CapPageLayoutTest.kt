package so.cap.mobile.features.cap

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CapPageLayoutTest {
    @Test
    fun aShortKeyboardWindowGivesThePinnedDraftOneRowInsteadOfTheToolbar() {
        val safeHeight = 82.dp
        assertTrue(needsComposerSpace(safeHeight))
        assertFalse(canStackComposerRows(safeHeight))
        assertEquals(
            CapPageLayout.VideoAside,
            capPageLayout(248.dp, 220.dp, safeHeight, keyboardOpen = true),
        )
    }

    @Test
    fun theToolbarFitsWhenItLeavesRoomForThePaddedField() {
        assertTrue(needsComposerSpace(135.dp))
        assertFalse(needsComposerSpace(136.dp))
        assertFalse(needsComposerSpace(445.dp))
    }

    @Test
    fun aPinOrReplyRowNeedsAFullTouchTargetAboveTheField() {
        assertFalse(canStackComposerRows(103.dp))
        assertTrue(canStackComposerRows(104.dp))
    }

    @Test
    fun aLandscapePhoneSitsTheVideoBesideTheList() {
        assertEquals(
            CapPageLayout.SideBySide,
            capPageLayout(860.dp, 330.dp, 330.dp, keyboardOpen = false),
        )
    }

    @Test
    fun aShortWindowKeepsTheVideoWhileTheKeyboardIsDown() {
        assertEquals(
            CapPageLayout.Stacked,
            capPageLayout(360.dp, 380.dp, 380.dp, keyboardOpen = false),
        )
    }

    @Test
    fun theKeyboardOnASmallPhoneMovesTheVideoAside() {
        assertEquals(
            CapPageLayout.VideoAside,
            capPageLayout(360.dp, 640.dp, 300.dp, keyboardOpen = true),
        )
    }

    @Test
    fun aLargerPhoneKeepsTheVideoWithTheKeyboardUp() {
        assertEquals(
            CapPageLayout.Stacked,
            capPageLayout(412.dp, 800.dp, 650.dp, keyboardOpen = true),
        )
    }

    @Test
    fun theKeyboardNeverTurnsAPortraitPageSideways() {
        assertEquals(
            CapPageLayout.VideoAside,
            capPageLayout(412.dp, 800.dp, 340.dp, keyboardOpen = true),
        )
    }
}
