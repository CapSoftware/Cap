package so.cap.mobile.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.FreshAppState

@RunWith(AndroidJUnit4::class)
class MediaProbeTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val context = ApplicationProvider.getApplicationContext<android.content.Context>()
    private val root = File(context.cacheDir, "media-probe-test").apply { mkdirs() }
    private val staging = File(root, "staging")
    private val probe = MediaProbe(context.contentResolver, staging)

    @After
    fun removeFiles() {
        root.deleteRecursively()
    }

    private fun picked(name: String, write: (File) -> Unit): Uri =
        Uri.fromFile(File(root, name).apply(write))

    private fun failure(uri: Uri): String {
        try {
            probe.prepare(uri)
        } catch (error: UploadPreparationException) {
            return error.message.orEmpty()
        }
        fail("Prepared ${uri.lastPathSegment}")
        return ""
    }

    @Test
    fun photosBecomeJpegsNoLargerThan4096Pixels() {
        val uri =
            picked("Whiteboard.png") { file ->
                val image = Bitmap.createBitmap(5000, 2500, Bitmap.Config.ARGB_8888)
                file.outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
                image.recycle()
            }

        val prepared = probe.prepare(uri)

        assertEquals("Whiteboard.jpg", prepared.fileName)
        assertEquals("image/jpeg", prepared.contentType)
        assertTrue(prepared.isImage)
        assertEquals(staging, prepared.file.parentFile)
        assertEquals(prepared.file.length(), prepared.size)
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(prepared.file.path, bounds)
        assertEquals("image/jpeg", bounds.outMimeType)
        assertEquals(4096, bounds.outWidth)
        assertEquals(2048, bounds.outHeight)
    }

    @Test
    fun filesThatAreNotVideosOrPhotosAreRefused() {
        val uri = picked("notes.txt") { it.writeText("not a video") }

        assertEquals(UploadPreparationException.UNSUPPORTED, failure(uri))
        assertFalse(staging.listFiles().orEmpty().any())
    }

    @Test
    fun videosThatCannotBeReadAreRefusedAndNotKept() {
        val uri = picked("broken.mp4") { it.writeText("not really a video") }

        assertEquals(UploadPreparationException.UNREADABLE, failure(uri))
        assertFalse(staging.listFiles().orEmpty().any())
    }
}
