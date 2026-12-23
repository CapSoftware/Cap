package so.cap.mobile

import android.app.Notification
import android.app.NotificationManager
import android.os.ParcelFileDescriptor
import android.service.notification.StatusBarNotification
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.net.ConnectException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import org.junit.rules.ExternalResource
import so.cap.mobile.app.Appearance
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.RememberedSignIn

class FreshAppState : ExternalResource() {
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"

    override fun before() = reset()

    override fun after() = reset()

    private fun reset() {
        app.services.vault.clear()
        app.services.firstRun.reset()
        // Android's own dialog for the tile outlives the app and keeps focus from the next test.
        app.services.firstRun.settleTile()
        runBlocking {
            app.services.signInMemory.update { RememberedSignIn() }
            app.services.playback.setSpeed(1f)
            app.services.playback.setCaptionsEnabled(true)
        }
        resetSettings()
        // Android's own dialog offering Cap's tile outlives the test that asked for it, and covers
        // the shade in the ones after it.
        app.services.firstRun.settleTile()
        runBlocking { app.services.capture.reset() }
        shell("appops set ${app.packageName} SYSTEM_ALERT_WINDOW default")
        stopWork()
        resetFixture()
    }

    private fun resetSettings() {
        val settings = app.services.settings
        val defaults = RecordingDefaults()
        settings.setAppearance(Appearance.System)
        settings.setRecordingQuality(defaults.quality)
        settings.setRecordingFramesPerSecond(defaults.framesPerSecond)
        settings.setRecordingCountdownSeconds(defaults.countdownSeconds)
        settings.setRecordingCameraOn(defaults.cameraOn)
        settings.setRecordingMicrophoneOn(defaults.microphoneOn)
        settings.setQuietWhileRecording(false)
        awaitUntil("The settings to return to a fresh install's", SAVE_MILLIS) {
            settings.recordingDefaults.first() == defaults &&
                settings.appearance.first() == Appearance.System &&
                !settings.quietWhileRecording.first()
        }
    }

    private fun awaitUntil(what: String, millis: Long, done: suspend () -> Boolean) {
        val reached = runBlocking {
            withTimeoutOrNull(millis) {
                while (!done()) delay(POLL_MILLIS)
                true
            }
        }
        checkNotNull(reached) { "$what took longer than $millis ms" }
    }

    private fun stopWork() {
        val work = app.services.workManager
        work.cancelAllWork().result.get()
        val notifications = app.getSystemService(NotificationManager::class.java)
        // A cancelled worker's foreground notification stays up until the worker has actually
        // stopped, and NotificationManager.cancelAll cannot take it down.
        awaitUntil("A foreground notification to come down", WORK_STOPS_MILLIS) {
            notifications.activeNotifications.none { it.isForeground() }
        }
        work.pruneWork().result.get()
        // The next launch would finish an upload the cancelled worker left behind and post its
        // notification into the next test's shade.
        app.services.pendingUploads.removeAll()
        notifications.cancelAll()
    }

    private fun shell(command: String) {
        ParcelFileDescriptor.AutoCloseInputStream(
                InstrumentationRegistry.getInstrumentation()
                    .uiAutomation
                    .executeShellCommand(command)
            )
            .use { it.readBytes() }
    }

    private fun StatusBarNotification.isForeground() =
        notification.flags and Notification.FLAG_FOREGROUND_SERVICE != 0

    // The fixture server keeps what a test changes in memory for as long as it runs, so a change
    // outlives the test and every later run against the same server.
    private fun resetFixture() {
        patch("/api/mobile/user/active-organization", JSONObject().put("organizationId", "org_cap"))
        patch(
            "/api/mobile/user/notification-preferences",
            JSONObject()
                .put("comments", true)
                .put("replies", true)
                .put("views", true)
                .put("anonymousViews", true)
                .put("reactions", true),
        )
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
        private const val WORK_STOPS_MILLIS = 60_000L
        private const val SAVE_MILLIS = 10_000L
        private const val POLL_MILLIS = 50L
        private const val RICHIE_KEY = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e"
    }
}
