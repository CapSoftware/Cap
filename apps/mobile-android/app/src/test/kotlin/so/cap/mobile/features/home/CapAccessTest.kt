package so.cap.mobile.features.home

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.mobile.app.Samples

class CapAccessTest {
    @Test
    fun everyCapSaysWhoCanOpenIt() {
        val open =
            Samples.decodedCap("a")
                .copy(isPublic = true, isProtected = false, linkRestricted = false)
        assertEquals(CapAccess.Public, CapAccess.of(open))
        assertEquals(CapAccess.Password, CapAccess.of(open.copy(isProtected = true)))
        assertEquals(CapAccess.Organisation, CapAccess.of(open.copy(linkRestricted = true)))
        assertEquals(
            CapAccess.Private,
            CapAccess.of(open.copy(isPublic = false, isProtected = true, linkRestricted = true)),
        )
    }
}
