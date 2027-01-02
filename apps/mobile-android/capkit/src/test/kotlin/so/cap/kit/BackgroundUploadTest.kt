package so.cap.kit

import java.io.File
import java.io.IOException
import java.time.Duration
import java.time.Instant
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class BackgroundUploadTest {
    @get:Rule val folder = TemporaryFolder()
    private val picked = Instant.parse("2026-12-01T10:00:00Z")

    private fun makeDirectory(): File = File(folder.root, "bg uploads/Application Support")

    private fun staged(directory: File, name: String): File =
        File(directory, name).apply { writeText("VIDEO") }

    private fun record(id: String, source: File, temporaryBody: File? = null) =
        PendingUpload(
            userId = "user_1",
            organizationId = "org_1",
            folderId = null,
            title = "Clip",
            isImage = false,
            pickedFrom = "content://media/picked/$id",
            file = StagedFile(source.path, "Clip.mp4", "video/mp4", size = 5),
            cap = made("cap_of_$id"),
            capMadeAt = picked,
            temporaryBody = temporaryBody?.path,
            createdAt = picked,
            id = id,
        )

    private fun made(capId: String) =
        UploadCreated(
            capId,
            "https://cap.so/s/$capId",
            "u/$capId/raw-upload.mp4",
            UploadTarget.Put("https://r2.example.com/$capId", emptyMap()),
        )

    private fun PendingUploads.markUploaded(id: String) =
        update(id) { it.copy(state = PendingUpload.State.UPLOADED) }

    @Test
    fun recordsSurviveARelaunchAndRemovalDeletesFiles() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val source = staged(directory, "a clip.mov")
        uploads.add(record("cap_a", source))

        val relaunched = PendingUploads(directory)
        assertEquals(listOf("cap_a"), relaunched.records.map { it.id })
        assertEquals(PendingUpload.State.UPLOADING, relaunched.records.first().state)

        relaunched.remove("cap_a")
        assertTrue(relaunched.records.isEmpty())
        assertFalse(source.exists())
        assertTrue(PendingUploads(directory).records.isEmpty())
    }

    @Test
    fun savesFromManyThreadsLeaveTheNewestStateOnDisk() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val count = 40
        for (index in 0 until count) {
            uploads.add(record("cap_$index", staged(directory, "clip $index.mov")))
        }
        val threads = Executors.newFixedThreadPool(8)
        threads.invokeAll(
            (0 until count).map { index ->
                Callable { if (index % 2 == 0) uploads.remove("cap_$index") }
            }
        )
        threads.shutdown()
        val onDisk = PendingUploads(directory).records.map { it.id }.toSet()
        assertEquals(uploads.records.map { it.id }.toSet(), onDisk)
        assertEquals(count / 2, onDisk.size)
        assertEquals(
            (1 until count step 2).map { "clip $it.mov" }.toSet() + "pending.json",
            directory.list().orEmpty().toSet(),
        )
    }

    @Test
    fun orphanCleanupKeepsReferencedFiles() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val kept = staged(directory, "kept clip.mov")
        val orphan = staged(directory, "orphan.mov")
        uploads.add(record("cap_b", kept))
        uploads.removeOrphanedFiles()
        assertTrue("a file still being prepared must survive", orphan.exists())
        uploads.removeOrphanedFiles(olderThan = Duration.ofSeconds(-1))
        assertTrue(kept.exists())
        assertFalse(orphan.exists())
        assertEquals(1, uploads.records.size)
        assertEquals(1, PendingUploads(directory).records.size)
    }

    @Test
    fun relaunchSweepsFilesLeftBehindButNotOnesBeingPrepared() {
        val directory = makeDirectory()
        PendingUploads(directory).add(record("cap_d", staged(directory, "kept clip.mov")))
        val abandoned = staged(directory, "abandoned.mov")
        val oldBody = staged(directory, "old body.multipart")
        val preparing = staged(directory, "preparing.mov")
        val elevenMinutesAgo = System.currentTimeMillis() - Duration.ofMinutes(11).toMillis()
        abandoned.setLastModified(elevenMinutesAgo)
        oldBody.setLastModified(elevenMinutesAgo)
        File(directory, "kept clip.mov").setLastModified(elevenMinutesAgo)

        val relaunched = PendingUploads(directory)

        assertFalse(abandoned.exists())
        assertFalse(oldBody.exists())
        assertTrue(preparing.exists())
        assertTrue(File(directory, "kept clip.mov").exists())
        assertEquals(listOf("cap_d"), relaunched.records.map { it.id })
    }

    @Test
    fun cancelAllForgetsEverything() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val source = staged(directory, "clip.mov")
        uploads.add(record("cap_c", source))
        uploads.removeAll()
        assertTrue(uploads.records.isEmpty())
        assertTrue(PendingUploads(directory).records.isEmpty())
        assertFalse(source.exists())
    }

    @Test
    fun aSaveThatCannotBeWrittenLeavesTheRecordsAndFilesAsTheyWere() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val source = staged(directory, "clip.mov")
        val body = staged(directory, "clip.multipart")
        uploads.add(record("cap_h", source, body))
        val before = uploads.records

        directory.setWritable(false)
        try {
            assertThrows(IOException::class.java) { uploads.remove("cap_h") }
            assertThrows(IOException::class.java) { uploads.markUploaded("cap_h") }
            assertThrows(IOException::class.java) { uploads.removeAll() }
            assertThrows(IOException::class.java) {
                uploads.add(record("cap_i", staged(folder.root, "other.mov")))
            }
            assertEquals(before, uploads.records)
            assertTrue(source.exists())
            assertTrue(body.exists())
        } finally {
            directory.setWritable(true)
        }
        assertEquals(
            listOf("cap_h" to body.path),
            PendingUploads(directory).records.map { it.id to it.temporaryBody },
        )
    }

    @Test
    fun aBodyPreparedAfterSignOutDoesNotBringTheUploadBack() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val body = staged(directory, "clip.multipart")
        uploads.add(record("cap_f", staged(directory, "clip.mov")))
        uploads.removeAll()

        val attached = uploads.update("cap_f") { it.copy(temporaryBody = body.path) }

        assertNull(attached)

        assertTrue(uploads.records.isEmpty())
        assertTrue(PendingUploads(directory).records.isEmpty())
    }

    @Test
    fun aPreparedBodyIsRecordedAgainstItsUpload() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val body = staged(directory, "clip.multipart")
        uploads.add(record("cap_g", staged(directory, "clip.mov")))

        uploads.update("cap_g") { it.copy(temporaryBody = body.path) }

        assertEquals(body.path, PendingUploads(directory).records.single().temporaryBody)
    }

    @Test
    fun aPickIsRememberedBeforeItIsCopiedAndBeforeItHasACap() {
        val directory = makeDirectory()
        val pick =
            record("pick", File(directory, "none")).copy(file = null, cap = null, capMadeAt = null)
        PendingUploads(directory).add(pick)

        val relaunched = PendingUploads(directory)
        assertEquals(listOf(pick), relaunched.records)
        assertNull(relaunched.ofCap("cap_of_pick"))

        val copy = StagedFile(staged(directory, "clip.mov").path, "Clip.mov", "video/quicktime", 5)
        relaunched.update("pick") { it.copy(file = copy, cap = made("cap_1")) }

        val again = PendingUploads(directory)
        assertEquals(copy, again.of("pick")?.file)
        assertEquals("pick", again.ofCap("cap_1")?.id)
    }

    @Test
    fun whatFailedKeepsItsFileAndStartsOverWithoutItsOldCap() {
        val directory = makeDirectory()
        val uploads = PendingUploads(directory)
        val source = staged(directory, "clip.mov")
        val body = staged(directory, "clip.multipart")
        uploads.add(
            record("late", staged(directory, "late.mov")).copy(createdAt = picked.plusSeconds(1))
        )
        uploads.add(record("clip", source, body).copy(linkCopied = true))

        assertNull(uploads.markUploaded("unknown"))
        uploads.markUploaded("clip")
        assertTrue("the server can still refuse it", source.exists())
        uploads.update("clip") { it.startedOver().copy(failure = "Try again.") }

        val relaunched = PendingUploads(directory)
        assertEquals(uploads.records, relaunched.records)
        assertEquals(listOf("clip", "late"), relaunched.records.map { it.id })
        val failed = checkNotNull(relaunched.of("clip"))
        assertEquals(PendingUpload.State.UPLOADING, failed.state)
        assertEquals("Try again.", failed.failure)
        assertNull(failed.cap)
        assertFalse(failed.linkCopied)
        assertTrue(source.exists())

        relaunched.remove("clip")
        assertFalse(source.exists())
        assertFalse(body.exists())
    }

    @Test
    fun anUnreadableStoreStartsEmptyAndIsReplaced() {
        val directory = makeDirectory()
        directory.mkdirs()
        File(directory, "pending.json").writeText("{\"cap_x\":{\"capId\":")
        val uploads = PendingUploads(directory)
        assertTrue(uploads.records.isEmpty())
        uploads.add(record("cap_e", staged(directory, "clip.mov")))
        assertEquals(listOf("cap_e"), PendingUploads(directory).records.map { it.id })
    }

    @Test
    fun requestsDropCredentialsAndRejectUnsafeTargets() {
        val directory = makeDirectory().apply { mkdirs() }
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
        val directory = makeDirectory().apply { mkdirs() }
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
        val directory = makeDirectory().apply { mkdirs() }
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
