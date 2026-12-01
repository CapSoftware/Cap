package so.cap.kit

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class BackgroundUploadTest {
    @get:Rule val folder = TemporaryFolder()

    private fun makeDirectory(): File = folder.newFolder("bg uploads", "Application Support")

    private fun staged(directory: File, name: String): File =
        File(directory, name).apply { writeText("VIDEO") }

    @Test
    fun requestsDropCredentialsAndRejectUnsafeTargets() {
        val directory = makeDirectory()
        val file = staged(directory, "my clip.mp4")
        val engine = UploadEngine(CapEnvironment.PRODUCTION)
        fun prepare(target: UploadTarget, source: File = file) =
            engine.prepareRequest(source, "clip.mp4", "video/mp4", 5, target, directory)

        val put =
            prepare(
                UploadTarget.Put(
                    "https://r2.example.com/x",
                    mapOf(
                        "Content-Type" to "video/mp4",
                        "Authorization" to "Bearer leak",
                        "Cookie" to "a=b",
                        "Host" to "evil",
                    ),
                )
            )
        assertEquals("PUT", put.request.method)
        assertEquals("video/mp4", put.request.header("Content-Type"))
        assertNull(put.request.header("Authorization"))
        assertNull(put.request.header("Cookie"))
        assertEquals(file, put.bodyFile)
        assertNull(put.temporaryBody)

        val post =
            prepare(UploadTarget.S3Post("https://s3.example.com", mapOf("key" to "u/v/raw.mp4")))
        assertEquals("POST", post.request.method)
        assertEquals(directory, post.temporaryBody?.parentFile)

        assertEquals(
            UploadError.InsecureTarget,
            uploadFailure { prepare(UploadTarget.Put("http://r2.example.com/x", emptyMap())) },
        )
        assertEquals(
            UploadError.FileUnavailable,
            uploadFailure {
                prepare(
                    UploadTarget.Put("https://r2.example.com/x", emptyMap()),
                    File(directory, "missing.mp4"),
                )
            },
        )
    }

    @Test
    fun requestsCarryOnlyWhatTheTargetAllows() {
        val directory = makeDirectory()
        val file = staged(directory, "clip.mp4")
        val engine = UploadEngine(CapEnvironment.PRODUCTION)
        val headers =
            mapOf(
                "content-type" to "video/mp4",
                "x-amz-meta-userid" to "user_1",
                "AUTHORIZATION" to "Bearer leak",
                "cookie" to "a=b",
                "HOST" to "evil.example",
                "Content-Length" to "1",
                "connection" to "close",
                "Transfer-Encoding" to "chunked",
            )
        val kept = mapOf("content-type" to "video/mp4", "x-amz-meta-userid" to "user_1")

        val put =
            engine.prepareRequest(
                file,
                "clip.mp4",
                "video/mp4",
                5,
                UploadTarget.Put("https://r2.example.com/x", headers),
                directory,
            )
        assertEquals(kept, put.request.headers.toMap())
        assertNull(put.request.body?.contentType())
        assertEquals(5L, put.request.body?.contentLength())

        val drive =
            engine.prepareRequest(
                file,
                "clip.mp4",
                "video/mp4",
                5,
                UploadTarget.DriveResumable("https://www.googleapis.com/upload/x", headers),
                directory,
            )
        assertEquals("PUT", drive.request.method)
        assertEquals(kept + ("Content-Range" to "bytes 0-4/5"), drive.request.headers.toMap())
        assertEquals(file, drive.bodyFile)
        assertNull(drive.temporaryBody)

        val unsized =
            engine.prepareRequest(
                file,
                "clip.mp4",
                "video/mp4",
                0,
                UploadTarget.DriveResumable("https://www.googleapis.com/upload/x", headers),
                directory,
            )
        assertNull(unsized.request.header("Content-Range"))

        val post =
            engine.prepareRequest(
                file,
                "clip \"one\".mp4",
                "video/mp4",
                5,
                UploadTarget.S3Post(
                    "https://s3.example.com",
                    mapOf("key" to "u/v/raw.mp4", "Content-Type" to "video/mp4"),
                ),
                directory,
            )
        val contentType = post.request.header("Content-Type").orEmpty()
        val boundary = contentType.removePrefix("multipart/form-data; boundary=")
        assertEquals(
            mapOf("Content-Type" to "multipart/form-data; boundary=$boundary"),
            post.request.headers.toMap(),
        )
        assertEquals(post.temporaryBody, post.bodyFile)
        assertEquals(
            "--$boundary\r\nContent-Disposition: form-data; name=\"Content-Type\"\r\n\r\n" +
                "video/mp4\r\n--$boundary\r\nContent-Disposition: form-data; name=\"key\"\r\n\r\n" +
                "u/v/raw.mp4\r\n--$boundary\r\nContent-Disposition: form-data; name=\"file\"; " +
                "filename=\"clip one.mp4\"\r\nContent-Type: video/mp4\r\n\r\nVIDEO\r\n" +
                "--$boundary--\r\n",
            post.bodyFile.readText(),
        )
        assertEquals(post.bodyFile.length(), post.request.body?.contentLength())
    }

    @Test
    fun headersThatCannotBeSentAreRefused() {
        val directory = makeDirectory()
        val file = staged(directory, "clip.mp4")
        val engine = UploadEngine(CapEnvironment.PRODUCTION)
        for (headers in
            listOf(
                mapOf("X-Note" to "a\r\nAuthorization: Bearer leak"),
                mapOf("X-Note\r\nAuthorization" to "Bearer leak"),
                mapOf("" to "empty"),
                mapOf("X-Note" to "caf\u00E9"),
            )) {
            for (target in
                listOf(
                    UploadTarget.Put("https://r2.example.com/x", headers),
                    UploadTarget.DriveResumable("https://www.googleapis.com/upload/x", headers),
                )) {
                assertEquals(
                    headers.toString(),
                    UploadError.InsecureTarget,
                    uploadFailure {
                        engine.prepareRequest(file, "clip.mp4", "video/mp4", 5, target, directory)
                    },
                )
            }
        }
    }
}
