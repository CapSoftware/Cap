package so.cap.mobile

import androidx.navigation3.runtime.NavBackStack
import androidx.navigation3.runtime.NavKey
import androidx.navigation3.runtime.serialization.NavBackStackSerializer
import androidx.navigation3.runtime.serialization.NavKeySerializer
import java.io.File
import java.nio.file.Files
import java.time.Instant
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.Bootstrap
import so.cap.kit.CapJson
import so.cap.kit.CapsPage
import so.cap.kit.PendingUpload
import so.cap.kit.PendingUploads
import so.cap.kit.SnapshotCache
import so.cap.kit.StagedFile
import so.cap.kit.UploadCreated
import so.cap.kit.UploadTarget

class ReleaseShrinkTest {
    private val fixtures = File(checkNotNull(System.getProperty("capFixtures")))

    @Test
    fun backStackSurvivesSaveAndRestore() {
        val serializer = NavBackStackSerializer(NavKeySerializer<NavKey>())
        val stack =
            NavBackStack<NavKey>().apply {
                add(Route.Caps)
                add(Route.Folder("folder-1", "Demos", "space-1"))
                add(Route.Cap("abc123", startTime = 12.5, commentId = "comment-1"))
                add(Route.CapAnalytics("abc123", "Walkthrough"))
            }

        val restored = Json.decodeFromString(serializer, Json.encodeToString(serializer, stack))

        assertEquals(stack.toList(), restored.toList())
    }

    @Test
    fun fixturesDecodeAndSurviveTheSnapshotCache() {
        val caps = CapJson.json.decodeFromString(CapsPage.serializer(), fixture("caps.json"))
        val bootstrap =
            CapJson.json.decodeFromString(Bootstrap.serializer(), fixture("bootstrap.json"))
        val cache = SnapshotCache(Files.createTempDirectory("snapshots").toFile())

        val cached = runBlocking {
            cache.write(CapsPage.serializer(), caps, "user_richie", "caps")
            cache.write(Bootstrap.serializer(), bootstrap, "user_richie", "bootstrap")
            cache.read(CapsPage.serializer(), "user_richie", "caps") to
                cache.read(Bootstrap.serializer(), "user_richie", "bootstrap")
        }

        assertTrue(caps.caps.isNotEmpty())
        assertEquals(caps to bootstrap, cached)
    }

    @Test
    fun pendingUploadsSurviveARelaunch() {
        val directory = Files.createTempDirectory("pending").toFile()
        val record =
            PendingUpload(
                userId = "user_richie",
                organizationId = null,
                folderId = "folder_launch",
                title = "Demo",
                isImage = false,
                pickedFrom = "content://media/picked/1",
                file = StagedFile("source.mp4", "Demo.mp4", "video/mp4", size = 1024),
                cap =
                    UploadCreated(
                        "abc123",
                        "https://cap.so/s/abc123",
                        "user_richie/abc123/result.mp4",
                        UploadTarget.Put("https://r2.example.com/x", mapOf("Content-Type" to "a")),
                    ),
                createdAt = Instant.parse("2026-12-01T21:00:00Z"),
            )
        PendingUploads(directory).apply {
            add(record)
            update(record.id) { it.copy(state = PendingUpload.State.UPLOADED) }
        }

        assertEquals(
            listOf(record.copy(state = PendingUpload.State.UPLOADED)),
            PendingUploads(directory).records,
        )
    }

    private fun fixture(name: String) = File(fixtures, name).readText()
}
