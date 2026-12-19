package so.cap.mobile.features.auth

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AuthBrowserTest {
    private val firefox = "org.mozilla.firefox"
    private val hyperOs = "com.mi.globalbrowser"
    private val samsung = "com.sec.android.app.sbrowser"
    private val chrome = "com.android.chrome"
    private val chromeBeta = "com.chrome.beta"

    @Test
    fun aDefaultBrowserWithAuthTabIsUsed() {
        val supported = setOf(samsung, chrome)

        assertEquals(samsung, authTabBrowser(samsung, listOf(chrome, samsung), supported::contains))
    }

    @Test
    fun chromeIsChosenWhenTheDefaultBrowserHasNoAuthTab() {
        val supported = setOf(samsung, chromeBeta, chrome)

        assertEquals(
            chrome,
            authTabBrowser(
                hyperOs,
                listOf(hyperOs, samsung, chromeBeta, chrome),
                supported::contains,
            ),
        )
    }

    @Test
    fun anotherChromeChannelComesBeforeOtherBrowsers() {
        val supported = setOf(samsung, chromeBeta)

        assertEquals(
            chromeBeta,
            authTabBrowser(hyperOs, listOf(samsung, chrome, chromeBeta), supported::contains),
        )
    }

    @Test
    fun anyBrowserWithAuthTabIsUsedWhenNoChromeHasIt() {
        val supported = setOf(samsung)

        assertEquals(
            samsung,
            authTabBrowser(hyperOs, listOf(firefox, chrome, samsung), supported::contains),
        )
    }

    @Test
    fun noBrowserIsChosenWhenNoneSupportsAuthTab() {
        assertNull(authTabBrowser(hyperOs, listOf(hyperOs, firefox, chrome)) { false })
        assertNull(authTabBrowser(null, emptyList()) { true })
    }
}
