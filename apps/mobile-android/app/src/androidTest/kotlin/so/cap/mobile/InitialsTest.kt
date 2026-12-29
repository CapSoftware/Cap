package so.cap.mobile

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.designsystem.firstCharacter
import so.cap.mobile.designsystem.initials

@RunWith(AndroidJUnit4::class)
class InitialsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    @Test
    fun keepsAnEmojiSequenceWhole() {
        val astronaut = "\uD83D\uDC69\u200D\uD83D\uDE80"
        val flag = "\uD83C\uDDEC\uD83C\uDDE7"
        assertEquals(astronaut + "A", initials("$astronaut Ada"))
        assertEquals(flag, "$flag Team".firstCharacter())
    }
}
