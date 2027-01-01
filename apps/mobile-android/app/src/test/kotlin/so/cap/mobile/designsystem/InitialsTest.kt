package so.cap.mobile.designsystem

import org.junit.Assert.assertEquals
import org.junit.Test

class InitialsTest {
    @Test
    fun takesTheFirstLetterOfTheFirstTwoWords() {
        assertEquals("RM", initials("Richie McIlroy"))
        assertEquals("RM", initials("  richie   mcilroy  junior "))
        assertEquals("R", initials("richie"))
        assertEquals("", initials("   "))
    }

    @Test
    fun keepsACharacterOutsideTheBasicPlaneWhole() {
        assertEquals("\uD842\uDFB7\u592A", initials("\uD842\uDFB7\u91CE \u592A\u90CE"))
        assertEquals("\uD83D\uDE00S", initials("\uD83D\uDE00 smile"))
        assertEquals("\uD842\uDFB7", "\uD842\uDFB7\u91CE\u5BB6".firstCharacter())
    }

    @Test
    fun keepsALetterWithItsCombiningMark() {
        assertEquals("E\u0301", initials("e\u0301mile"))
        assertEquals("e\u0301", "e\u0301mile".firstCharacter())
    }

    @Test
    fun hasNoFirstCharacterInAnEmptyName() {
        assertEquals("", "".firstCharacter())
    }
}
