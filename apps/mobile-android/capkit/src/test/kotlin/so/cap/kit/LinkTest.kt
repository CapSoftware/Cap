package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class AuthCallbackTest {
    private val key = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e"

    @Test
    fun acceptsExactCallback() {
        val session = AuthCallback.session("cap://auth?api_key=$key&user_id=user_123")
        assertEquals(ApiKeySession(apiKey = key, userId = "user_123"), session)
    }

    @Test
    fun surfacesProviderErrors() {
        val error =
            assertThrows(AuthCallbackError.Provider::class.java) {
                AuthCallback.session("cap://auth?error_description=Access%20denied")
            }
        assertEquals("Access denied", error.detail)
        assertEquals("Access denied", error.message)
    }

    @Test
    fun rejectsMalformedCallbacks() {
        val cases =
            listOf(
                "https://auth?api_key=$key&user_id=user_123",
                "cap://evil?api_key=$key&user_id=user_123",
                "cap://auth/extra?api_key=$key&user_id=user_123",
                "cap://user@auth?api_key=$key&user_id=user_123",
                "cap://auth:8080?api_key=$key&user_id=user_123",
                "cap://auth?api_key=short&user_id=user_123",
                "cap://auth?api_key=$key&user_id=../../etc",
                "cap://auth?api_key=$key&api_key=0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7f&user_id=user_123",
                "cap://auth?user_id=user_123",
                "cap://auth",
            )
        for (raw in cases) {
            val error =
                assertThrows(raw, AuthCallbackError.InvalidCallback::class.java) {
                    AuthCallback.session(raw)
                }
            assertEquals("Sign in did not return a Cap session. Try again.", error.message)
        }
    }

    @Test
    fun trimsValuesAndCapsProviderMessages() {
        val session = AuthCallback.session("CAP://AUTH/?api_key=%20$key%20&user_id=user_123")
        assertEquals(key, session.apiKey)
        val long = "👍".repeat(250)
        val error =
            assertThrows(AuthCallbackError.Provider::class.java) {
                AuthCallback.session("cap://auth?error_description=$long")
            }
        assertEquals("👍".repeat(200), error.detail)
        assertThrows(AuthCallbackError.InvalidCallback::class.java) {
            AuthCallback.session("cap://auth?error_description=&user_id=user_123")
        }
    }

    @Test
    fun readsTheStateOnlyWhenItAppearsOnce() {
        assertEquals(
            "abc_DEF-0123456789",
            AuthCallback.state("cap://auth?api_key=$key&state=abc_DEF-0123456789"),
        )
        assertNull(AuthCallback.state("cap://auth?api_key=$key"))
        assertNull(AuthCallback.state("cap://auth?state=one&state=two"))
    }

    @Test
    fun makesAnUnguessableUrlSafeState() {
        val states = List(64) { AuthCallback.newState() }
        assertEquals(states.size, states.toSet().size)
        states.forEach { assertTrue(it, Regex("[A-Za-z0-9_-]{32}").matches(it)) }
    }
}

class DeepLinkTest {
    @Test
    fun parsesShareLinks() {
        val cases =
            listOf(
                "https://cap.so/s/abc123" to "abc123",
                "https://www.cap.so/s/abc_123-x" to "abc_123-x",
                "https://videos.acme.com/s/abc123" to "abc123",
                "https://cap.so/s/abc123?t=12" to "abc123",
                "cap://s/abc123" to "abc123",
            )
        for ((raw, expected) in cases) {
            val link = DeepLink.parse(raw)
            assertTrue("Expected a share link for $raw", link is DeepLink.Share)
            assertEquals(raw, expected, (link as DeepLink.Share).target.id.rawValue)
        }
    }

    @Test
    fun parsesStopScreenRecording() {
        assertEquals(
            DeepLink.StopScreenRecording,
            DeepLink.parse(DeepLink.STOP_SCREEN_RECORDING_URL),
        )
        assertNull(DeepLink.parse("cap://record/stop/now"))
        assertNull(DeepLink.parse("https://cap.so/record/stop"))
    }

    @Test
    fun parsesRecorderLinks() {
        assertEquals(
            DeepLink.OpenRecorder(mode = null, start = false),
            DeepLink.parse("cap://record"),
        )
        assertEquals(
            DeepLink.OpenRecorder(mode = null, start = true),
            DeepLink.parse("cap://record/start"),
        )
        assertEquals(
            DeepLink.OpenRecorder(RecorderLaunchMode.INSTANT, start = true),
            DeepLink.parse("cap://record/instant/start"),
        )
        assertEquals(
            DeepLink.OpenRecorder(RecorderLaunchMode.STUDIO, start = false),
            DeepLink.parse("cap://record/studio"),
        )
        assertEquals(
            DeepLink.OpenRecorder(RecorderLaunchMode.SCREENSHOT, start = true),
            DeepLink.parse(DeepLink.recorderUrl(RecorderLaunchMode.SCREENSHOT, start = true)),
        )
        assertNull(DeepLink.parse("cap://record/instant/start/now"))
        assertNull(DeepLink.parse("cap://record/camera/start"))
        assertNull(DeepLink.parse("cap://record/instant?start=true"))
    }

    @Test
    fun rejectsOtherLinks() {
        val cases =
            listOf(
                "http://cap.so/s/abc123",
                "https://cap.so/s/",
                "https://cap.so/s/abc/def",
                "https://cap.so/dashboard",
                "https://cap.so/s/abc%2F..",
                "https://user:pass@cap.so/s/abc123",
                "cap://s/abc/def",
                "cap://settings",
                "javascript://s/abc",
            )
        for (raw in cases) {
            assertFalse("Unexpected share link for $raw", DeepLink.parse(raw) is DeepLink.Share)
        }
    }

    @Test
    fun parsesUserInput() {
        assertEquals(
            "abc123",
            ShareLinkParser.capIdFromUserInput("  https://cap.so/s/abc123  ")?.rawValue,
        )
        assertEquals("abc123", ShareLinkParser.capIdFromUserInput("cap.so/s/abc123")?.rawValue)
        assertEquals("abc123", ShareLinkParser.capIdFromUserInput("abc123")?.rawValue)
        assertNull(ShareLinkParser.capIdFromUserInput("not a link"))
        assertNull(ShareLinkParser.capIdFromUserInput("https://loom.com/share/abc"))
        assertNull(ShareLinkParser.capIdFromUserInput(""))
    }

    @Test
    fun capIDRejectsUnsafeCharacters() {
        assertNotNull(CapId.parse("abc"))
        assertNull(CapId.parse("a/b"))
        assertNull(CapId.parse(".."))
        assertNull(CapId.parse("a b"))
        assertNull(CapId.parse("ä"))
        assertNull(CapId.parse("a".repeat(129)))
    }

    @Test
    fun shareTargetsReadTimeAndComment() {
        val target =
            (DeepLink.parse("https://cap.so/s/abc?t=83.5&comment=c_12") as DeepLink.Share).target
        assertEquals(83.5, target.startTime)
        assertEquals("c_12", target.commentId)
        val bad =
            (DeepLink.parse("https://cap.so/s/abc?t=-1&comment=../x") as DeepLink.Share).target
        assertNull(bad.startTime)
        assertNull(bad.commentId)
        val huge = (DeepLink.parse("cap://s/abc?t=1e12&reply=r1") as DeepLink.Share).target
        assertNull(huge.startTime)
        assertEquals("r1", huge.commentId)
        val id = CapId.parse("abc")!!
        assertEquals("https://cap.so/s/abc?t=83", CapEnvironment.PRODUCTION.shareUrl(id, 83.9))
        assertEquals("https://cap.so/s/abc", CapEnvironment.PRODUCTION.shareUrl(id, 0.4))
    }

    @Test
    fun readsPathsAndQueriesTheWayFoundationDoes() {
        assertEquals(DeepLink.StopScreenRecording, DeepLink.parse("CAP://RECORD/stop/"))
        assertNull(DeepLink.parse("cap://record/Stop"))
        for (raw in
            listOf(
                "https://cap.so/s/abc/",
                "https://cap.so//s/abc",
                "cap://S//abc",
                "HTTPS://cap.so/s/abc#x",
            )) {
            assertEquals(
                raw,
                CapId.parse("abc"),
                (DeepLink.parse(raw) as? DeepLink.Share)?.target?.id,
            )
        }
        for (raw in
            listOf(
                "https://cap.so/s%2Fabc",
                "https://cap.so/S/abc",
                "https:///s/abc",
                "https://@cap.so/s/abc",
                "cap:s/abc",
            )) {
            assertNull(raw, DeepLink.parse(raw))
        }
        val encoded =
            (DeepLink.parse("https://cap.so/s/abc?x&t=1%2E5&t=9&comment=&reply=r1")
                    as DeepLink.Share)
                .target
        assertEquals(1.5, encoded.startTime)
        assertNull(encoded.commentId)
        for (time in listOf("12f", "0x10", "nan", "inf", "604801", "0", "\u0663", "\uFF11\uFF12")) {
            val target = (DeepLink.parse("cap://s/abc?t=$time") as DeepLink.Share).target
            assertNull(time, target.startTime)
        }
        assertEquals(
            604800.0,
            (DeepLink.parse("cap://s/abc?t=604800") as DeepLink.Share).target.startTime,
        )
    }
}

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
    fun aPrivateAddressIsExactlyFourPlainNumbers() {
        for (host in
            listOf(
                "10.1.2.3.evil.example",
                "evil.10.1.2.3",
                "10.evil.1.example.2.3",
                "192.168.1.1.",
                "10..0.0.1",
                "10.0.1",
                "10.0.0.0.1",
                "+10.0.0.1",
                "192.168.-0.1",
                "10.0.0.256",
                "10.0.0.1000",
                "010.0.0.1",
                "10.0.0.01",
                "10.0.0.١",
                "10.0.0.1 ",
                "",
            )) {
            assertFalse(host, CapEnvironment.isLocalDevelopmentHost(host))
        }
        for (host in listOf("10.0.0.0", "10.255.255.255", "172.20.10.2", "192.168.255.1")) {
            assertTrue(host, CapEnvironment.isLocalDevelopmentHost(host))
        }
        for (origin in
            listOf(
                "http://10.1.2.3.evil.example",
                "http://10.1.2.3.evil.example:3000",
                "http://192.168.1.1.",
                "http://010.0.0.1:3000",
            )) {
            assertNull(origin, CapEnvironment.parse(origin, allowInsecureLocalhost = true))
        }
        assertEquals(
            "http://10.1.2.3:3000",
            CapEnvironment.parse("http://10.1.2.3:3000", allowInsecureLocalhost = true)?.baseUrl,
        )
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
    fun mediaURLsCannotSmuggleAnotherHostPastTheLocalOrigin() {
        val local = CapEnvironment.parse("http://localhost:3000", allowInsecureLocalhost = true)!!
        for (url in
            listOf(
                "http://evil.example\\@localhost:3000/x",
                "http://evil.example:3000\\@localhost:3000/x",
                "http://localhost:3000@evil.example/x",
                "http://evil.example#@localhost:3000/x",
                "http://localhost.:3000/x",
                "http://localhost:3000.evil.example/x",
                "\\\\evil.example/x",
                "/\\evil.example/x",
                "http://local\thost:3000/x",
            )) {
            assertNull(url, SafeUrl.media(url, local))
        }
        assertEquals(
            "http://localhost:3000/@evil.example/x",
            SafeUrl.media("http://localhost:3000\\@evil.example/x", local),
        )
        assertEquals("http://localhost:3000/x", SafeUrl.media("HTTP://LOCALHOST:3000/x", local))
        assertEquals(
            "https://evil.example/@cap.so/x",
            SafeUrl.media("https://evil.example\\@cap.so/x", CapEnvironment.PRODUCTION),
        )
        assertEquals("https://cap.so/privacy", SafeUrl.web(" HTTPS://Cap.so/privacy "))
        assertEquals(
            "https://evil.example/@cap.so/x",
            SafeUrl.web("https://evil.example\\@cap.so/x"),
        )
        assertNull(SafeUrl.web("https://cap.so\t/privacy"))
        assertNull(SafeUrl.web("//cap.so/privacy"))
    }

    @Test
    fun acceptedOriginsAreOnesTheHTTPClientCanReach() {
        for (origin in
            listOf(
                "https://cap.so",
                "https://cap.so:8443",
                "https://my_host.local",
                "https://cap.so.",
                "https://[::1]:8443",
                "http://localhost:3000",
                "http://192.168.1.20:3000",
            )) {
            val environment = CapEnvironment.parse(origin, allowInsecureLocalhost = true)
            assertEquals(origin, origin, environment?.baseUrl)
            assertTrue(origin, environment!!.isSameOrigin(environment.url("api/mobile/bootstrap")))
        }
        for (origin in
            listOf(
                "https://a..b",
                "https://cap.so..",
                "https://cap.so:65536",
                "https://cap.so:0",
            )) {
            assertNull(origin, CapEnvironment.parse(origin, allowInsecureLocalhost = true))
        }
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

    @Test
    fun aPastedMessageGivesItsCodeAndNotTheFirstDigitsInIt() {
        assertEquals(
            "482791",
            VerificationCode.find("Cap 2026. Your code is 482791. It works for 10 minutes."),
        )
        assertEquals("482791", VerificationCode.find("482 791"))
        assertEquals("482791", VerificationCode.find("Code: 482-791"))
        assertEquals("4827", VerificationCode.find("4827"))
        assertEquals("123456", VerificationCode.find("12345678"))
        assertEquals("", VerificationCode.find("no digits here"))
    }

    @Test
    fun validatesEmailsAndCodes() {
        assertTrue(EmailValidator.isValid(" Richie@Cap.so "))
        assertEquals("richie@cap.so", EmailValidator.normalize(" Richie@Cap.so "))
        assertFalse(EmailValidator.isValid("richie@cap"))
        assertFalse(EmailValidator.isValid("richie cap@cap.so"))
        assertFalse(EmailValidator.isValid("@cap.so"))
        assertEquals("123456", VerificationCode.sanitize("12a3 45-678"))
        assertEquals("", VerificationCode.sanitize("١٢٣"))
        assertTrue(VerificationCode.isComplete("123456"))
        assertFalse(VerificationCode.isComplete("12345"))
    }

    @Test
    fun rejectsEmailsAndKeysOutsideTheLimits() {
        assertTrue(EmailValidator.isValid("a".repeat(64) + "@cap.so"))
        assertFalse(EmailValidator.isValid("a".repeat(65) + "@cap.so"))
        assertFalse(EmailValidator.isValid("a@" + "b".repeat(250) + ".so"))
        assertFalse(EmailValidator.isValid("a@b@cap.so"))
        assertFalse(EmailValidator.isValid("a@cap..so"))
        assertFalse(EmailValidator.isValid("a@-cap.so"))
        assertFalse(EmailValidator.isValid("a@cap-.so"))
        assertFalse(VerificationCode.isComplete("12345６"))
        assertTrue(ApiKeyValidator.isPlausible("a".repeat(16)))
        assertFalse(ApiKeyValidator.isPlausible("a".repeat(15)))
        assertFalse(ApiKeyValidator.isPlausible("a".repeat(513)))
        assertFalse(ApiKeyValidator.isPlausible("a".repeat(15) + " "))
        assertFalse(ApiKeyValidator.isPlausible("a".repeat(15) + "é"))
    }
}
