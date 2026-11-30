package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Test

class CapKitTest {
    @Test
    fun apiPathPrefixMatchesTheMobileApiGroup() {
        assertEquals("/api/mobile", CapKit.API_PATH_PREFIX)
    }
}
