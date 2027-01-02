package so.cap.mobile.features.home

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.CapEnvironment
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope

class CapWebsiteTest {
    private val site = CapEnvironment.PRODUCTION
    private val space = LibraryScope.Space("design")

    @Test
    fun aFolderOpensWhereItCanBeChanged() {
        assertEquals(
            "${site.baseUrl}/dashboard/folder/f",
            site.folderUrl(LibraryScope.Personal, "f"),
        )
        assertEquals("${site.baseUrl}/dashboard/spaces/design/folder/f", site.folderUrl(space, "f"))
    }

    @Test
    fun capsAreMovedFromThePageThatListsThem() {
        val personal = LibraryKey("org", LibraryScope.Personal, folderId = null)
        assertEquals("${site.baseUrl}/dashboard/caps", site.capsUrl(personal))
        assertEquals(
            "${site.baseUrl}/dashboard/folder/f",
            site.capsUrl(personal.copy(folderId = "f")),
        )
        assertEquals(
            "${site.baseUrl}/dashboard/spaces/design",
            site.capsUrl(personal.copy(scope = space)),
        )
    }
}
