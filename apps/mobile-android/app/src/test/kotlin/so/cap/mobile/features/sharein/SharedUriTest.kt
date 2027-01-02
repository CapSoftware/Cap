package so.cap.mobile.features.sharein

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SharedUriTest {
    private fun accepts(scheme: String?, authority: String?) =
        acceptsShared(scheme, authority, "so.cap.mobile")

    @Test
    fun anotherAppsContentIsAccepted() {
        assertTrue(accepts("content", "media"))
        assertTrue(accepts("content", "10@com.google.android.apps.photos.contentprovider"))
        assertTrue(accepts("content", "so.cap.mobiles.files"))
    }

    @Test
    fun anotherAppCannotMakeCapUploadCapsOwnFiles() {
        assertFalse(accepts("file", ""))
        assertFalse(accepts("content", "so.cap.mobile.files"))
        assertFalse(accepts("content", "0@so.cap.mobile.files"))
        assertFalse(accepts("content", null))
        assertFalse(accepts(null, null))
    }
}
