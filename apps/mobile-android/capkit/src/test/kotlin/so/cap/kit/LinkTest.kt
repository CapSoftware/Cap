package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class EnvironmentTest {
    @Test
    fun acceptsHTTPSOrigins() {
        assertEquals(
            "https://cap.so",
            CapEnvironment.parse("https://cap.so", allowInsecureLocalhost = false)?.baseUrl,
        )
        assertEquals(
            "https://cap.so",
            CapEnvironment.parse("https://CAP.so/", allowInsecureLocalhost = false)?.baseUrl,
        )
    }

    @Test
    fun onlyAllowsHTTPForLocalDevelopment() {
        assertNull(CapEnvironment.parse("http://cap.so", allowInsecureLocalhost = true))
        assertNull(CapEnvironment.parse("http://localhost:3000", allowInsecureLocalhost = false))
        assertEquals(
            "http://localhost:3000",
            CapEnvironment.parse("http://localhost:3000", allowInsecureLocalhost = true)?.baseUrl,
        )
        assertNotNull(
            CapEnvironment.parse("http://192.168.1.20:3000", allowInsecureLocalhost = true)
        )
        assertNull(CapEnvironment.parse("http://8.8.8.8:3000", allowInsecureLocalhost = true))
    }

    @Test
    fun rejectsOriginsWithExtras() {
        assertNull(CapEnvironment.parse("https://cap.so/api", allowInsecureLocalhost = false))
        assertNull(CapEnvironment.parse("https://cap.so?x=1", allowInsecureLocalhost = false))
        assertNull(CapEnvironment.parse("https://a:b@cap.so", allowInsecureLocalhost = false))
        assertNull(CapEnvironment.parse("ftp://cap.so", allowInsecureLocalhost = true))
    }

    @Test
    fun sameOriginComparesSchemeHostAndPort() {
        val env = CapEnvironment.PRODUCTION
        assertTrue(env.isSameOrigin("https://cap.so/api/x"))
        assertTrue(env.isSameOrigin("https://cap.so:443/api/x"))
        assertFalse(env.isSameOrigin("http://cap.so/api/x"))
        assertFalse(env.isSameOrigin("https://cap.so.evil.com/api/x"))
        assertFalse(env.isSameOrigin("https://cdn.cap.so/x"))
    }

    @Test
    fun safeURLsRequireHTTPS() {
        assertNotNull(SafeUrl.web("https://cap.so/privacy"))
        assertNull(SafeUrl.web("http://cap.so/privacy"))
        assertNull(SafeUrl.web("javascript:alert(1)"))
        assertEquals(
            "https://cap.so/api/mobile/caps/x/thumbnail",
            SafeUrl.media("/api/mobile/caps/x/thumbnail", CapEnvironment.PRODUCTION),
        )
        assertNull(SafeUrl.media("file:///etc/passwd", CapEnvironment.PRODUCTION))
    }

    @Test
    fun rejectsOriginsThatAreNotPlainHosts() {
        for (origin in
            listOf(
                "https://cap so",
                "https://cap.so:abc",
                "https://:80",
                "https://@cap.so",
                "https://cap.so//",
                "https://cap.so#",
                "https:cap.so",
                "cap.so",
            )) {
            assertNull(origin, CapEnvironment.parse(origin, allowInsecureLocalhost = true))
        }
        assertEquals(
            "https://cap.so:8443",
            CapEnvironment.parse(" HTTPS://Cap.So:8443 ", allowInsecureLocalhost = false)?.baseUrl,
        )
    }

    @Test
    fun treatsOnlyPrivateAddressesAsLocalDevelopmentHosts() {
        for (host in
            listOf(
                "localhost",
                "127.0.0.1",
                "mac.local",
                "10.0.0.5",
                "172.16.0.1",
                "172.31.9.9",
                "192.168.0.2",
            )) {
            assertTrue(host, CapEnvironment.isLocalDevelopmentHost(host))
        }
        for (host in listOf("172.15.0.1", "172.32.0.1", "192.169.0.1", "11.0.0.1", "example.com")) {
            assertFalse(host, CapEnvironment.isLocalDevelopmentHost(host))
        }
    }

    @Test
    fun mediaURLsStayOnHTTPSOrTheLocalOrigin() {
        val local = CapEnvironment.parse("http://localhost:3000", allowInsecureLocalhost = true)!!
        assertEquals("http://localhost:3000/x/y", SafeUrl.media("x/y", local))
        assertEquals("http://localhost:3000/x", SafeUrl.media("http://localhost:3000/x", local))
        assertNull(SafeUrl.media("http://localhost:3902/x", local))
        assertEquals("https://s3.example.com/x", SafeUrl.media("https://s3.example.com/x", local))
        assertEquals("https://evil.com/x", SafeUrl.media("//evil.com/x", CapEnvironment.PRODUCTION))
        assertNull(SafeUrl.media(null, CapEnvironment.PRODUCTION))
    }

    @Test
    fun buildsSiteLinksUnderTheBaseURL() {
        val env = CapEnvironment.PRODUCTION
        assertEquals("https://cap.so/privacy", env.privacyUrl)
        assertEquals("https://cap.so/terms", env.termsUrl)
        assertEquals("https://cap.so/docs", env.supportUrl)
        assertEquals("https://cap.so/dashboard", env.dashboardUrl)
        assertEquals("https://cap.so/dashboard/settings/organization/billing", env.upgradeUrl)
    }
}
