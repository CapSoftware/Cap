package so.cap.mobile.features.cap

import java.io.IOException
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.Reply

class SaveToDeviceTest {
    @get:Rule val folder = TemporaryFolder()

    private var server: ApiServer? = null
    private val video = ByteArray(64 * 1024) { (it % 251).toByte() }

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun serving(status: Int = 200): String {
        val started = ApiServer { Reply(status, mapOf("Content-Type" to "video/mp4"), video) }
        server = started
        return started.environment.url("media/demo.mp4")
    }

    @Test
    fun aDownloadedVideoIsWrittenWithItsExtension() = runBlocking {
        val url = serving()

        val file = OkHttpClient().downloadVideo(url, "Board update.MOV", folder.root)

        assertEquals("mov", file.extension)
        assertArrayEquals(video, file.readBytes())
    }

    @Test
    fun aFileNameWithoutAVideoExtensionIsSavedAsMp4() {
        assertEquals("mp4", videoExtension("cap_london"))
        assertEquals("mp4", videoExtension("notes.txt"))
        assertEquals("m4v", videoExtension("clip.m4v"))
        assertEquals("Board update.mov", videoDisplayName("Board update.MOV"))
        assertEquals("cap_london.mp4", videoDisplayName("cap_london"))
        assertEquals("Cap.mp4", videoDisplayName(" .mp4"))
    }

    @Test
    fun aRefusedDownloadLeavesNoFile() = runBlocking {
        val url = serving(status = 404)

        val failure =
            try {
                OkHttpClient().downloadVideo(url, "cap_london.mp4", folder.root)
                null
            } catch (refused: IOException) {
                refused
            }

        assertEquals("HTTP 404", failure?.message)
        assertTrue(folder.root.listFiles().orEmpty().isEmpty())
    }
}
