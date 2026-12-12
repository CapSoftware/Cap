package so.cap.mobile

import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.net.ConnectException
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import org.junit.rules.ExternalResource

class FreshAppState : ExternalResource() {
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"

    override fun before() = reset()

    override fun after() = reset()

    private fun reset() {
        app.services.vault.clear()
        app.services.firstRun.reset()
        runBlocking {
            app.services.playback.setSpeed(1f)
            app.services.playback.setCaptionsEnabled(true)
        }
        resetFixture()
    }

    // The fixture server keeps what a test changes in memory for as long as it runs, so a change
    // outlives the test and every later run against the same server.
    private fun resetFixture() {
        patch("/api/mobile/user/active-organization", JSONObject().put("organizationId", "org_cap"))
    }

    private fun patch(path: String, body: JSONObject) {
        val request =
            Request.Builder()
                .url("$fixture$path")
                .header("Authorization", "Bearer $RICHIE_KEY")
                .patch(body.toString().toRequestBody("application/json".toMediaType()))
                .build()
        try {
            OkHttpClient().newCall(request).execute().use {
                check(it.isSuccessful) { "The fixture answered $path with ${it.code}" }
            }
        } catch (_: ConnectException) {}
    }

    companion object {
        const val OUTERMOST = Int.MIN_VALUE
        private const val RICHIE_KEY = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e"
    }
}
