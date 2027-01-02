package so.cap.mobile.app

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.os.Build
import androidx.annotation.OptIn
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.media3.common.util.UnstableApi
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.builtins.serializer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.CapApplication
import so.cap.mobile.FreshAppState
import so.cap.mobile.features.cap.WatchedCache

@RunWith(AndroidJUnit4::class)
class LocalDataTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val manager = app.getSystemService(NotificationManager::class.java)

    @Before
    fun allowNotifications() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .grantRuntimePermission(app.packageName, Manifest.permission.POST_NOTIFICATIONS)
        }
        manager.cancelAll()
    }

    @After
    fun removeNotifications() {
        manager.cancelAll()
    }

    private fun await(signal: () -> Boolean) {
        val resource =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = signal()
            }
        compose.registerIdlingResource(resource)
        try {
            compose.waitForIdle()
        } finally {
            compose.unregisterIdlingResource(resource)
        }
    }

    private fun postedTags() =
        manager.activeNotifications
            .filter { it.notification.flags and Notification.FLAG_GROUP_SUMMARY == 0 }
            .map { it.tag }
            .sortedWith(nullsFirst(naturalOrder()))

    @Test
    fun removingLocalDataTakesDownEveryNotificationTheAppPosted() {
        val notifications = app.services.notifications
        fun upload(title: String) =
            notifications.upload(title, LiveKind.Video, LiveState(LivePhase.Done), stale = false)
        notifications.post("cap_ready", upload("Video from Photos"))
        notifications.post("cap_loom", upload("Loom import"))
        await { postedTags().containsAll(listOf("cap_loom", "cap_ready")) }

        runBlocking { app.services.removeLocalData() }
        // The notification service applies posts and cancels in order, so once this one shows,
        // any cancel asked for before it has been applied.
        notifications.post("cap_after", upload("Posted after"))
        await { "cap_after" in postedTags() }

        assertEquals(listOf("cap_after"), postedTags())
    }

    /**
     * Looks at every file the app has, not at a list of features, so a new feature that keeps
     * something of a person's fails here until signing out removes it.
     */
    @OptIn(UnstableApi::class)
    @Test
    fun removingLocalDataLeavesNoFileOfThePersonAnywhere() {
        val services = app.services
        val watched = WatchedCache.get(app)
        runBlocking {
            services.cache.write(String.serializer(), "Kyoto for $CAP", USER, "library")
            services.playback.setPosition(CAP, 12.0)
        }
        services.studioProjects.screen(services.studioProjects.create()).writeText(CAP)
        services.images.diskCache!!.openEditor(CAP)!!.let {
            it.data.toFile().writeText(CAP)
            it.commit()
        }
        val hole = watched.startReadWrite(CAP, 0, CAP.length.toLong())
        val piece = watched.startFile(CAP, 0, CAP.length.toLong())
        piece.writeText(CAP)
        watched.commitFile(piece, CAP.length.toLong())
        watched.releaseHoleSpan(hole)
        for (folder in listOf(app.cacheDir, app.noBackupFilesDir)) {
            folder.resolve("a-new-feature").apply { mkdirs() }.resolve("$CAP.bin").writeText(CAP)
        }
        assertTrue(filesNaming(CAP).size >= 6)

        runBlocking { services.removeLocalData() }

        assertEquals(emptyList<String>(), files().filter { path -> STAYS.none(path::matches) })
        assertEquals(emptyList<String>(), filesNaming(CAP) + filesNaming(USER))
    }

    private fun files() =
        app.dataDir
            .walkTopDown()
            .filter { it.isFile }
            .map { it.relativeTo(app.dataDir).path }
            .toList()

    private fun filesNaming(person: String) =
        files().filter { path -> person in path || app.dataDir.resolve(path).names(person) }

    // A speech model another test left here is too big to read in one go.
    private fun File.names(person: String) =
        inputStream().use { input ->
            val block = ByteArray(1 shl 20)
            var before = ""
            generateSequence { input.read(block).takeIf { it >= 0 } }
                .any { read ->
                    val text = before + String(block, 0, read, Charsets.ISO_8859_1)
                    before = text.takeLast(person.length - 1)
                    person in text
                }
        }

    private companion object {
        const val CAP = "cap_of_the_last_person"
        const val USER = "user_who_signed_out"
        val STAYS =
            listOf(
                Regex("cache/so\\.cap\\.mobile\\.images/journal"),
                Regex("cache/watched/[0-9a-f]+\\.uid"),
                Regex("code_cache/.*"),
                Regex("databases/exoplayer_internal\\.db.*"),
                Regex("files/datastore/[a-z]+\\.preferences_pb"),
                Regex("files/profile[A-Za-z]+"),
                Regex("no_backup/androidx\\.work\\.workdb.*"),
                Regex("no_backup/models/.*"),
                Regex("no_backup/sign-in\\.json"),
                Regex("shared_prefs/.*"),
            )
    }
}
