package so.cap.mobile.features.home

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.mobile.app.Samples
import so.cap.mobile.features.home.CapAction.CopyLink
import so.cap.mobile.features.home.CapAction.Delete
import so.cap.mobile.features.home.CapAction.MakePrivate
import so.cap.mobile.features.home.CapAction.MakePublic
import so.cap.mobile.features.home.CapAction.Rename
import so.cap.mobile.features.home.CapAction.Share
import so.cap.mobile.features.home.CapAction.StopUpload

class CapActionTest {
    private val cap = Samples.decodedCap("a")

    @Test
    fun theOwnerOfAPublicCapCanMakeItPrivateAndDeleteIt() {
        assertEquals(
            listOf(CopyLink, Share, Rename, MakePrivate, Delete),
            CapAction.available(cap, owned = true),
        )
    }

    @Test
    fun aCapThatIsStillUploadingIsStoppedAndNotDeleted() {
        assertEquals(
            listOf(CopyLink, Share, Rename, MakePrivate, StopUpload),
            CapAction.available(cap, owned = true, isUploading = true),
        )
    }

    @Test
    fun theOwnerOfAPrivateCapCanMakeItPublic() {
        assertEquals(
            listOf(CopyLink, Share, Rename, MakePublic, Delete),
            CapAction.available(cap.copy(isPublic = false), owned = true),
        )
    }

    @Test
    fun someoneElseCanOnlyCopyAndShare() {
        assertEquals(listOf(CopyLink, Share), CapAction.available(cap, owned = false))
    }

    @Test
    fun aCapWhoseLinkIsNotAnHttpsLinkIsNotShared() {
        val odd = cap.copy(shareUrl = "http://cap.so/s/a")

        assertEquals(listOf(CopyLink), CapAction.available(odd, owned = false))
    }
}
