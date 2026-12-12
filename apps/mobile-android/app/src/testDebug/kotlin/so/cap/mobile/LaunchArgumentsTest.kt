package so.cap.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.CapEnvironment
import so.cap.kit.CredentialSnapshot

class LaunchArgumentsTest {
    private val key = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e"
    private val local =
        checkNotNull(CapEnvironment.parse("http://localhost:4310", allowInsecureLocalhost = true))

    @Test
    fun aKeyAndUserForALocalServerBecomeASession() {
        assertEquals(
            CredentialSnapshot(key, "user_richie"),
            LaunchArguments.session("$key:user_richie", local),
        )
    }

    @Test
    fun aSessionIsNeverSeededForAServerThatIsNotLocal() {
        assertNull(LaunchArguments.session("$key:user_richie", CapEnvironment.PRODUCTION))
        val remote =
            checkNotNull(CapEnvironment.parse("https://cap.example", allowInsecureLocalhost = true))
        assertNull(LaunchArguments.session("$key:user_richie", remote))
    }

    @Test
    fun anArgumentThatIsNotAKeyAndAUserIsIgnored() {
        assertNull(LaunchArguments.session(key, local))
        assertNull(LaunchArguments.session("nope:user_richie", local))
        assertNull(LaunchArguments.session("$key:", local))
        assertNull(LaunchArguments.session("$key:not a user", local))
        assertNull(LaunchArguments.session("", local))
    }
}
