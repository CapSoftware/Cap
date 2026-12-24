package so.cap.kit

import java.io.File
import java.time.Instant
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class RecordingTest {
    private fun job(
        phase: RecordingJob.Phase = RecordingJob.Phase.RECORDING,
        hasAudio: Boolean = true,
        segments: List<RecordedSegment> = emptyList(),
    ) =
        RecordingJob(
            userId = testCredentials.userId,
            title = "Cap Recording",
            format = RecordingJob.Format(width = 1080, height = 1920, fps = 30),
            organizationId = null,
            folderId = null,
            hasAudio = hasAudio,
            phase = phase,
            segments = segments,
        )

    private fun segment(
        track: RecordingTrack,
        index: Int,
        state: RecordedSegment.State = RecordedSegment.State.PENDING,
        duration: Double = 2.0,
    ) = RecordedSegment(track, index, if (index == 0) 0.0 else duration, bytes = 100, state = state)

    @Test
    fun subpathsMatchTheServerPattern() {
        val pattern = Regex("^segments/(?:video|audio)/(?:init\\.mp4|segment_[0-9]{3,6}\\.m4s)$")
        val cases =
            listOf(
                RecordingTrack.VIDEO to 0,
                RecordingTrack.AUDIO to 1,
                RecordingTrack.VIDEO to 42,
                RecordingTrack.AUDIO to 999,
                RecordingTrack.VIDEO to 1000,
                RecordingTrack.VIDEO to 18_000,
            )
        for ((track, index) in cases) {
            assertTrue(pattern.matches(RecordedSegment.subpath(track, index)))
        }
        assertEquals(
            "segments/video/segment_007.m4s",
            RecordedSegment.subpath(RecordingTrack.VIDEO, 7),
        )
        assertEquals(
            "audio_init.mp4",
            RecordedSegment(RecordingTrack.AUDIO, 0, duration = 0.0, bytes = 1).fileName,
        )
    }

    @Test
    fun plannerPrefetchesTheFirstSegmentsOfEachTrack() {
        val batch = RecordingTargetPlanner.subpathsToRequest(job(), emptySet())
        assertEquals(2 * RecordingTargetPlanner.LOOKAHEAD, batch.size)
        assertTrue("segments/video/init.mp4" in batch)
        assertTrue("segments/audio/init.mp4" in batch)
        assertTrue("segments/audio/segment_004.m4s" in batch)
    }

    @Test
    fun plannerWaitsWhileThereIsRunwayAndRefillsWhenLow() {
        val known = RecordingTargetPlanner.subpathsToRequest(job(), emptySet()).toSet()
        val early =
            job(
                segments =
                    listOf(
                        segment(RecordingTrack.VIDEO, 0, RecordedSegment.State.UPLOADED),
                        segment(RecordingTrack.AUDIO, 0, RecordedSegment.State.UPLOADED),
                        segment(RecordingTrack.VIDEO, 1),
                        segment(RecordingTrack.AUDIO, 1),
                    )
            )
        assertTrue(RecordingTargetPlanner.subpathsToRequest(early, known).isEmpty())

        val filled = RecordingTargetPlanner.LOOKAHEAD - RecordingTargetPlanner.RUNWAY + 1
        val later =
            job(
                segments =
                    (0 until filled).flatMap {
                        listOf(
                            segment(RecordingTrack.VIDEO, it, RecordedSegment.State.UPLOADED),
                            segment(RecordingTrack.AUDIO, it, RecordedSegment.State.UPLOADED),
                        )
                    }
            )
        val refill = RecordingTargetPlanner.subpathsToRequest(later, known)
        assertEquals(
            RecordedSegment.subpath(RecordingTrack.VIDEO, RecordingTargetPlanner.LOOKAHEAD),
            refill.first(),
        )
        val furthest = filled + RecordingTargetPlanner.LOOKAHEAD - 1
        assertTrue(RecordedSegment.subpath(RecordingTrack.AUDIO, furthest) in refill)
        assertFalse(refill.any { it in known })
    }

    @Test
    fun plannerOnlyAsksForWhatIsLeftOnceStopped() {
        val stopped =
            job(
                phase = RecordingJob.Phase.UPLOADING,
                segments =
                    listOf(
                        segment(RecordingTrack.VIDEO, 0, RecordedSegment.State.UPLOADED),
                        segment(RecordingTrack.VIDEO, 1),
                        segment(RecordingTrack.AUDIO, 0),
                    ),
            )
        val left = setOf("segments/video/segment_001.m4s", "segments/audio/init.mp4")
        assertEquals(left, RecordingTargetPlanner.subpathsToRequest(stopped, emptySet()).toSet())
        assertTrue(RecordingTargetPlanner.subpathsToRequest(stopped, left).isEmpty())
    }

    @Test
    fun plannerNeverExceedsTheServerBatchLimit() {
        val backlog =
            job(
                phase = RecordingJob.Phase.UPLOADING,
                segments = (1..60).map { segment(RecordingTrack.VIDEO, it) },
            )
        assertEquals(
            RecordingTargetPlanner.MAX_BATCH,
            RecordingTargetPlanner.subpathsToRequest(backlog, emptySet()).size,
        )
    }

    @Test
    fun plannerSkipsAudioWithoutAMicrophone() {
        val batch = RecordingTargetPlanner.subpathsToRequest(job(hasAudio = false), emptySet())
        assertFalse(batch.any { "audio" in it })
    }

    @Test
    fun plannerAsksForUnfinishedSegmentsBeforeTheOnesAhead() {
        val recording =
            job(
                segments =
                    listOf(
                        segment(RecordingTrack.VIDEO, 0, RecordedSegment.State.UPLOADED),
                        segment(RecordingTrack.VIDEO, 1, RecordedSegment.State.UPLOADING),
                        segment(RecordingTrack.VIDEO, 2),
                    ),
                hasAudio = false,
            )
        val batch = RecordingTargetPlanner.subpathsToRequest(recording, emptySet())
        assertEquals(
            (1..10).map { RecordedSegment.subpath(RecordingTrack.VIDEO, it) },
            batch,
        )
        assertEquals(batch.size, batch.toSet().size)
    }

    @Test
    fun completionListsContiguousSegments() {
        val recorded =
            job(
                    phase = RecordingJob.Phase.UPLOADING,
                    segments =
                        listOf(
                            segment(RecordingTrack.VIDEO, 0),
                            segment(RecordingTrack.VIDEO, 2, duration = 0.4),
                            segment(RecordingTrack.VIDEO, 1),
                            segment(RecordingTrack.AUDIO, 0),
                            segment(RecordingTrack.AUDIO, 1, duration = 0.0),
                        ),
                )
                .copy(durationSeconds = 2.4)
        val completion = recorded.completion()
        assertEquals(listOf(1, 2), completion.videoSegments.map { it.index })
        assertEquals(0.4, completion.videoSegments.last().duration, 0.0)
        assertEquals(
            "zero-length tails are clamped so the server accepts them",
            0.001,
            completion.audioSegments.first().duration,
            0.0,
        )
        assertEquals(500L, completion.totalBytes)
    }

    @Test
    fun completionRejectsGapsAndMissingInits() {
        val gap =
            job(
                    phase = RecordingJob.Phase.UPLOADING,
                    segments =
                        listOf(
                            segment(RecordingTrack.VIDEO, 0),
                            segment(RecordingTrack.VIDEO, 1),
                            segment(RecordingTrack.VIDEO, 3),
                        ),
                )
                .copy(durationSeconds = 6.0)
        assertEquals(RecordingError.MissingSegments, recordingFailure { gap.completion() })

        val noInit =
            job(
                    phase = RecordingJob.Phase.UPLOADING,
                    segments = listOf(segment(RecordingTrack.VIDEO, 1)),
                )
                .copy(durationSeconds = 2.0)
        assertEquals(RecordingError.MissingSegments, recordingFailure { noInit.completion() })

        val empty =
            job(
                    phase = RecordingJob.Phase.UPLOADING,
                    segments = listOf(segment(RecordingTrack.VIDEO, 0)),
                )
                .copy(durationSeconds = 1.0)
        assertEquals(RecordingError.Empty, recordingFailure { empty.completion() })
    }

    @Test
    fun completionOnlySendsWhatTheServerAccepts() {
        val video =
            listOf(
                segment(RecordingTrack.VIDEO, 0),
                segment(RecordingTrack.VIDEO, 1, duration = 12.0),
                segment(RecordingTrack.VIDEO, 2, duration = -1.0),
                segment(RecordingTrack.VIDEO, 3, duration = Double.NaN),
                segment(RecordingTrack.VIDEO, 4, duration = Double.POSITIVE_INFINITY),
                segment(RecordingTrack.VIDEO, 5, duration = 0.0005),
                segment(RecordingTrack.VIDEO, 6, duration = 10.0),
            )
        val recorded = job(RecordingJob.Phase.UPLOADING, segments = video)
        val completion = recorded.copy(durationSeconds = 20.0).completion()
        assertEquals(
            listOf(10.0, 0.001, 0.001, 10.0, 0.001, 10.0),
            completion.videoSegments.map { it.duration },
        )
        assertEquals((1..6).toList(), completion.videoSegments.map { it.index })
        assertTrue(completion.audioSegments.isEmpty())

        for (duration in listOf(null, 0.0, -2.0, Double.NaN)) {
            val unfinished = recorded.copy(durationSeconds = duration)
            assertEquals(RecordingError.Empty, recordingFailure { unfinished.completion() })
        }

        val audioInitOnly =
            recorded.copy(
                durationSeconds = 20.0,
                segments = video + segment(RecordingTrack.AUDIO, 0),
            )
        assertTrue(audioInitOnly.completion().audioSegments.isEmpty())
        val broken =
            listOf(
                listOf(segment(RecordingTrack.AUDIO, 1)),
                listOf(segment(RecordingTrack.AUDIO, 0), segment(RecordingTrack.AUDIO, 2)),
                listOf(
                    segment(RecordingTrack.AUDIO, 0),
                    segment(RecordingTrack.AUDIO, 1),
                    segment(RecordingTrack.AUDIO, 1),
                ),
            )
        for (audio in broken) {
            val damaged = recorded.copy(durationSeconds = 20.0, segments = video + audio)
            assertEquals(
                RecordingError.MissingSegments,
                recordingFailure { damaged.completion() },
            )
        }
    }

    @Test
    fun aJobIsReadyToCompleteOnceStoppedAndFullyUploaded() {
        val uploaded =
            listOf(
                segment(RecordingTrack.VIDEO, 0, RecordedSegment.State.UPLOADED),
                segment(RecordingTrack.VIDEO, 1, RecordedSegment.State.UPLOADED),
            )
        val ready =
            job(RecordingJob.Phase.UPLOADING, segments = uploaded)
                .copy(capId = "cap_rec", durationSeconds = 2.0)
        assertTrue(ready.isReadyToComplete)
        val notReady =
            listOf(
                ready.copy(phase = RecordingJob.Phase.RECORDING),
                ready.copy(phase = RecordingJob.Phase.COMPLETING),
                ready.copy(phase = RecordingJob.Phase.FAILED),
                ready.copy(capId = null),
                ready.copy(durationSeconds = null),
                ready.copy(segments = emptyList()),
                ready.copy(segments = uploaded + segment(RecordingTrack.VIDEO, 2)),
                ready.copy(
                    segments =
                        uploaded + segment(RecordingTrack.VIDEO, 2, RecordedSegment.State.UPLOADING)
                ),
            )
        for (job in notReady) assertFalse(job.toString(), job.isReadyToComplete)
    }

    @Test
    fun segmentNamesAreTheOnesTheServerAndTheWriterUse() {
        val names =
            mapOf(
                segment(RecordingTrack.VIDEO, 0) to ("segments/video/init.mp4" to "video_init.mp4"),
                segment(RecordingTrack.AUDIO, 0) to ("segments/audio/init.mp4" to "audio_init.mp4"),
                segment(RecordingTrack.VIDEO, 1) to
                    ("segments/video/segment_001.m4s" to "video_000001.m4s"),
                segment(RecordingTrack.AUDIO, 999) to
                    ("segments/audio/segment_999.m4s" to "audio_000999.m4s"),
                segment(RecordingTrack.VIDEO, 1000) to
                    ("segments/video/segment_1000.m4s" to "video_001000.m4s"),
                segment(RecordingTrack.AUDIO, 18_000) to
                    ("segments/audio/segment_18000.m4s" to "audio_018000.m4s"),
            )
        for ((segment, expected) in names) {
            assertEquals(expected, segment.subpath to segment.fileName)
            assertEquals(segment.index == 0, segment.isInitialization)
        }
    }

    @Test
    fun segmentNamesUseTheSameDigitsInEveryLocale() {
        val saved = Locale.getDefault()
        try {
            for (tag in listOf("ar-EG", "fa-IR", "hi-IN-u-nu-deva", "th-TH-u-nu-thai")) {
                Locale.setDefault(Locale.forLanguageTag(tag))
                val segment = segment(RecordingTrack.VIDEO, 42)
                assertEquals(tag, "segments/video/segment_042.m4s", segment.subpath)
                assertEquals(tag, "video_000042.m4s", segment.fileName)
            }
        } finally {
            Locale.setDefault(saved)
        }
    }

    @Test
    fun aJobReadsBackFromItsSavedForm() {
        val saved =
            """
            {"id":"job_1","userId":"user_123","title":"Cap Recording",
            "format":{"width":1080,"height":1920,"fps":30},"hasAudio":true,
            "createdAt":"2026-12-01T10:00:00Z","capId":"cap_rec",
            "shareUrl":"https://cap.so/s/cap_rec","phase":"uploading",
            "segments":[
            {"track":"video","index":0,"duration":0.0,"bytes":650,"state":"uploaded","attempts":0},
            {"track":"audio","index":1,"duration":2.005333,"bytes":24000,"state":"pending","attempts":3}
            ],"durationSeconds":2.4}
            """
                .trimIndent()
                .replace("\n", "")
        val job =
            job(
                    phase = RecordingJob.Phase.UPLOADING,
                    segments =
                        listOf(
                            RecordedSegment(
                                RecordingTrack.VIDEO,
                                index = 0,
                                duration = 0.0,
                                bytes = 650,
                                state = RecordedSegment.State.UPLOADED,
                            ),
                            RecordedSegment(
                                RecordingTrack.AUDIO,
                                index = 1,
                                duration = 2.005333,
                                bytes = 24_000,
                                attempts = 3,
                            ),
                        ),
                )
                .copy(
                    id = "job_1",
                    createdAt = Instant.parse("2026-12-01T10:00:00Z"),
                    capId = "cap_rec",
                    shareUrl = "https://cap.so/s/cap_rec",
                    durationSeconds = 2.4,
                )
        assertEquals(job, CapJson.json.decodeFromString<RecordingJob>(saved))
        assertEquals(saved, CapJson.json.encodeToString(job))
        assertEquals(24_650L, job.totalBytes)
        assertEquals(650L, job.uploadedBytes)
        assertEquals(listOf(RecordingTrack.VIDEO, RecordingTrack.AUDIO), job.tracks)
        assertEquals(listOf(RecordingTrack.VIDEO), job(hasAudio = false).tracks)
        assertFalse(job.isFinished)
        assertTrue(job.copy(phase = RecordingJob.Phase.FAILED).isFinished)
        assertTrue(job.copy(phase = RecordingJob.Phase.COMPLETED).isFinished)
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class RecordingUploadTest {
    @get:Rule val folder = TemporaryFolder()

    private fun recording(hasAudio: Boolean, userId: String = testCredentials.userId) =
        RecordingJob(
            userId = userId,
            title = "Cap Recording",
            format = RecordingJob.Format(width = 1080, height = 1920, fps = 30),
            organizationId = null,
            folderId = null,
            hasAudio = hasAudio,
        )

    private fun video(index: Int, bytes: Long = 32) =
        RecordedSegment(RecordingTrack.VIDEO, index, if (index == 0) 0.0 else 2.0, bytes)

    private fun audio(index: Int, bytes: Long = 16) =
        RecordedSegment(RecordingTrack.AUDIO, index, if (index == 0) 0.0 else 2.0, bytes)

    private fun write(
        uploads: RecordingUploads,
        jobId: String,
        segment: RecordedSegment,
        showsCap: Boolean = false,
    ) {
        File(uploads.directory(jobId), segment.fileName)
            .writeBytes(ByteArray(segment.bytes.toInt()) { 7 })
        uploads.add(segment, jobId, showsCap)
    }

    private suspend fun RecordingUploads.awaitJob(id: String, reached: (RecordingJob) -> Boolean) {
        coroutineScope {
            val seen =
                async(start = CoroutineStart.UNDISPATCHED) {
                    events.first { job(id)?.let(reached) == true }
                }
            if (job(id)?.let(reached) == true) seen.cancel() else seen.await()
        }
    }

    private suspend fun RecordingUploads.awaitUploaded(id: String, bytes: Long) =
        awaitJob(id) { it.uploadedBytes == bytes }

    private fun TestScope.world() = World(this, folder.newFolder())

    @Test
    fun uploadsWhileRecordingAndCompletesOnStop() = runTest {
        world().use { world ->
            world.refuseOnce += "/segments/video/segment_002.m4s"
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = true)
            uploads.begin(recording)
            for (index in 0..3) {
                write(uploads, recording.id, video(index, bytes = 64))
                write(uploads, recording.id, audio(index, bytes = 16))
            }
            uploads.awaitUploaded(recording.id, 4 * 80)
            assertEquals(RecordingJob.Phase.RECORDING, uploads.job(recording.id)?.phase)
            assertTrue("nothing completes while still recording", world.completed.isEmpty())

            uploads.finish(recording.id, durationSeconds = 6.0)
            uploads.events.first { it is RecordingUploadEvent.Completed }

            val completion: RecordingCompletion =
                CapJson.json.decodeFromJsonElement(world.completed.single())
            assertEquals(listOf(1, 2, 3), completion.videoSegments.map { it.index })
            assertEquals(listOf(1, 2, 3), completion.audioSegments.map { it.index })
            assertEquals(4 * 80L, completion.totalBytes)
            assertNull(uploads.job(recording.id))
            assertFalse(
                "the recording's files are deleted once Cap has it",
                File(world.root, recording.id).exists(),
            )

            assertTrue("PUT /segments/video/segment_002.m4s 403" in world.storageLog)
            assertEquals(
                "a refused segment is retried with a fresh link",
                1,
                world.storageLog.count { it == "PUT /segments/video/segment_002.m4s" },
            )
            assertTrue(
                "links are fetched in batches, not per segment",
                world.targetCalls.size < 4,
            )

            assertEquals(9, world.storage.requests.size)
            for (request in world.storage.requests) {
                assertEquals(listOf("video/mp4"), request.headers["content-type"])
                assertFalse("authorization" in request.headers)
                assertFalse("cookie" in request.headers)
                assertTrue(request.body.all { it == '\u0007' })
            }
            assertTrue(
                world.api.requests.all {
                    it.header("Authorization") == "Bearer ${testCredentials.apiKey}"
                }
            )
            val created = world.api.requests.first()
            assertEquals("POST /api/mobile/recordings", "${created.method} ${created.path}")
            assertEquals(
                json("""{"fileName":"Cap Recording.mp4","width":1080,"height":1920,"fps":30}"""),
                created.json,
            )
        }
    }

    @Test
    fun anUploadedSegmentIsOnlyDeletedOnceItsStateIsSaved() = runTest {
        world().use { world ->
            world.free = RecordingUploads.TIGHT_BYTES
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            val progress = Channel<Long>(Channel.UNLIMITED)
            backgroundScope.launch(start = CoroutineStart.UNDISPATCHED) {
                uploads.events.collect {
                    if (it is RecordingUploadEvent.Progress) progress.send(it.uploaded)
                }
            }
            uploads.begin(recording)
            val segments = (0..2).map(::video)
            for (segment in segments) write(uploads, recording.id, segment)
            val directory = uploads.directory(recording.id)

            fun checkInvariant() {
                val saved = world.savedJob(recording.id)
                for (segment in segments) {
                    if (File(directory, segment.fileName).exists()) continue
                    assertEquals(
                        "${segment.fileName} was deleted before its upload was saved",
                        RecordedSegment.State.UPLOADED,
                        saved?.segments?.firstOrNull { it.subpath == segment.subpath }?.state,
                    )
                }
            }
            var uploaded = 0L
            while (uploaded < 96) {
                uploaded = progress.receive()
                checkInvariant()
            }
            delay(5.seconds)
            checkInvariant()
            assertTrue(
                "files still go once their uploads are saved",
                segments.none { File(directory, it.fileName).exists() },
            )
        }
    }

    @Test
    fun whileThePhoneHasRoomTheWholeRecordingStaysPlayableUntilItIsSent() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = true)
            uploads.begin(recording)
            for (segment in listOf(video(0), audio(0), video(1), audio(1), video(2), audio(2))) {
                write(uploads, recording.id, segment)
            }
            assertNull(
                "a recording that still runs has no end to play to",
                uploads.film(recording.id),
            )
            uploads.awaitUploaded(recording.id, 144)
            delay(5.seconds)

            val completed = CompletableDeferred<Unit>()
            val answered = CompletableDeferred<Unit>()
            world.apiReply = { request ->
                if (request.path.endsWith("/complete")) {
                    completed.complete(Unit)
                    runBlocking { answered.await() }
                }
                null
            }
            uploads.finish(recording.id, durationSeconds = 4.0)
            completed.await()

            assertEquals(listOf(recording.id), uploads.unsent.first().map { it.job.id })
            val film = checkNotNull(uploads.film(recording.id))
            assertEquals(
                """
                #EXTM3U
                #EXT-X-VERSION:7
                #EXT-X-INDEPENDENT-SEGMENTS
                #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",NAME="Sound",DEFAULT=YES,AUTOSELECT=YES,URI="audio.m3u8"
                #EXT-X-STREAM-INF:BANDWIDTH=288,RESOLUTION=1080x1920,FRAME-RATE=30,AUDIO="sound"
                video.m3u8

                """
                    .trimIndent(),
                film.readText(),
            )
            assertEquals(
                """
                #EXTM3U
                #EXT-X-VERSION:7
                #EXT-X-TARGETDURATION:2
                #EXT-X-MEDIA-SEQUENCE:1
                #EXT-X-PLAYLIST-TYPE:VOD
                #EXT-X-MAP:URI="video_init.mp4"
                #EXTINF:2.000000,
                video_000001.m4s
                #EXTINF:2.000000,
                video_000002.m4s
                #EXT-X-ENDLIST

                """
                    .trimIndent(),
                File(film.parentFile, "video.m3u8").readText(),
            )

            assertTrue(File(film.parentFile, "video_000001.m4s").delete())
            assertNull("a recording with a part missing is not played", uploads.film(recording.id))
            answered.complete(Unit)
            uploads.unsent.first { it.isEmpty() }
            assertFalse(film.exists())
        }
    }

    @Test
    fun aCapStillKnowsItsRecordingOnceAllOfItIsSent() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            write(uploads, recording.id, video(0))
            write(uploads, recording.id, video(1))
            uploads.awaitJob(recording.id) { it.capId != null }
            val capId = checkNotNull(uploads.job(recording.id)?.capId)
            assertEquals(recording.id, uploads.recordingOf(capId))

            uploads.finish(recording.id, durationSeconds = 2.0)
            uploads.awaitNoUnfinishedJobs()

            assertNull(uploads.job(recording.id))
            assertEquals(recording.id, uploads.recordingOf(capId))
        }
    }

    @Test
    fun aRecordingThatCannotReachCapWaitsForANetwork() = runTest {
        world().use { world ->
            world.api.close()
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            write(uploads, recording.id, video(0))
            write(uploads, recording.id, video(1))
            uploads.finish(recording.id, durationSeconds = 2.0)

            val unsent = uploads.unsent.first { all -> all.any { it.waitingForNetwork } }.single()
            assertEquals(recording.id, unsent.job.id)
            assertNull(unsent.job.capId)
            assertNotNull(uploads.film(recording.id))
        }
    }

    @Test
    fun aRecordingCutOffWithoutANetworkIsStillHereWhenCapOpens() = runTest {
        world().use { world ->
            world.api.close()
            val cutOff = recording(hasAudio = false)
            val process = world.process(backgroundScope)
            val before = world.uploads(process)
            before.begin(cutOff)
            write(before, cutOff.id, video(0))
            write(before, cutOff.id, video(1))
            process.cancel()

            val reopened = world.uploads(backgroundScope)
            assertTrue(reopened.unsent.first().isEmpty())
            reopened.recoverInterrupted()

            val unsent = reopened.unsent.first().single()
            assertEquals(cutOff.id, unsent.job.id)
            assertEquals(2.0, unsent.job.durationSeconds)
            assertNotNull(reopened.film(cutOff.id))
            assertEquals(RecordingJob.Phase.UPLOADING, world.savedJob(cutOff.id)?.phase)
        }
    }

    @Test
    fun whenRoomRunsOutTheSentPartsGo() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            write(uploads, recording.id, video(0))
            write(uploads, recording.id, video(1))
            uploads.awaitUploaded(recording.id, 64)
            delay(5.seconds)
            val first = File(uploads.directory(recording.id), video(1).fileName)
            assertTrue(first.exists())

            world.free = RecordingUploads.TIGHT_BYTES - 1
            write(uploads, recording.id, video(2))
            assertFalse(first.exists())
            assertTrue(world.savedJob(recording.id) != null)
        }
    }

    @Test
    fun anUploadedSegmentStaysWhileItsStateCannotBeSaved() = runTest {
        world().use { world ->
            world.free = RecordingUploads.TIGHT_BYTES
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            val directory = uploads.directory(recording.id)
            val record = File(directory, "job.json")
            assertTrue(record.delete())
            File(record, "in the way").apply { parentFile.mkdirs() }.writeText("x")

            val segments = (0..2).map(::video)
            for (segment in segments) write(uploads, recording.id, segment)
            uploads.awaitUploaded(recording.id, 96)
            delay(10.seconds)
            assertEquals(
                segments.map { it.fileName },
                segments.map { it.fileName }.filter { File(directory, it).exists() },
            )

            assertTrue(record.deleteRecursively())
            uploads.finish(recording.id, durationSeconds = 4.0)
            assertTrue(
                segments.none { File(directory, it.fileName).exists() } ||
                    uploads.job(recording.id) == null
            )
            uploads.events.first { it is RecordingUploadEvent.Completed }
            assertEquals(3, world.storage.requests.size)
        }
    }

    @Test
    fun aFailedManifestReplacementKeepsTheCompletedTailOnRelaunch() = runTest {
        world().use { world ->
            val confirmed =
                listOf(video(0), video(1), audio(0), audio(1)).map {
                    it.copy(state = RecordedSegment.State.UPLOADED)
                }
            val job = recording(true).copy(capId = "cap_rec", segments = confirmed)
            world.save(job, video(1))
            val process = world.process(backgroundScope)
            val uploads = world.uploads(process, userId = null)
            val directory = uploads.directory(job.id)
            val manifest = File(directory, "job.json")
            val previous = manifest.readBytes()
            assertTrue(manifest.delete())
            assertTrue(manifest.mkdir())
            val tail = listOf(audio(2), video(2).copy(duration = 1.25), video(3))
            for (segment in tail) write(uploads, job.id, segment)
            File(directory, video(4).fileName).writeBytes(byteArrayOf(7))
            process.cancel()
            assertTrue(manifest.delete())
            manifest.writeBytes(previous)

            val restored = world.uploads(backgroundScope)
            assertEquals(confirmed + tail, restored.job(job.id)?.segments)
            restored.resumeAll()
            restored.events.first { it is RecordingUploadEvent.Completed }
            assertEquals(
                tail.map { "/${it.subpath}" }.sorted(),
                world.storage.requests.map { it.path }.sorted(),
            )
            val completion: RecordingCompletion =
                CapJson.json.decodeFromJsonElement(world.completed.single())
            assertEquals(5.25, completion.durationSeconds, 0.0)
            assertEquals(listOf(1, 2, 3), completion.videoSegments.map { it.index })
            assertEquals(listOf(1, 2), completion.audioSegments.map { it.index })
            assertTrue(world.uploads(backgroundScope).jobs.isEmpty())
        }
    }

    @Test
    fun aTruncatedSegmentCannotBeUploadedFromARecoveredManifest() = runTest {
        world().use { world ->
            val init = video(0).copy(state = RecordedSegment.State.UPLOADED)
            val job = recording(false).copy(capId = "cap_rec", segments = listOf(init))
            world.save(job)
            val uploads = world.uploads(backgroundScope, userId = null)
            val directory = uploads.directory(job.id)
            val manifest = File(directory, "job.json")
            assertTrue(manifest.delete())
            assertTrue(manifest.mkdir())
            write(uploads, job.id, video(1))
            File(directory, video(1).fileName).writeBytes(byteArrayOf(7))

            val restored = world.uploads(backgroundScope)
            assertEquals(2, restored.job(job.id)?.segments?.size)
            restored.resumeAll()
            restored.awaitNoUnfinishedJobs()
            assertEquals(RecordingError.MissingSegments.description, restored.job(job.id)?.failure)
            assertTrue(world.storage.requests.isEmpty())
            assertTrue(world.completed.isEmpty())
            restored.discard(job.id)
            assertTrue(world.uploads(backgroundScope).jobs.isEmpty())
        }
    }

    @Test
    fun anotherAccountsRecordingIsDiscarded() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val foreign = recording(hasAudio = true, userId = "someone_else")
            uploads.begin(foreign)
            assertNull(uploads.job(foreign.id))
            assertFalse(File(world.root, foreign.id).exists())

            val signedOut = world.uploads(backgroundScope, userId = null)
            val waiting = recording(hasAudio = true)
            signedOut.begin(waiting)
            write(signedOut, waiting.id, video(0))
            testScheduler.advanceUntilIdle()
            assertEquals(RecordingJob.Phase.RECORDING, signedOut.job(waiting.id)?.phase)
            assertTrue(File(signedOut.directory(waiting.id), "video_init.mp4").exists())
            assertTrue(world.api.requests.isEmpty())
            assertTrue(world.storage.requests.isEmpty())
        }
    }

    @Test
    fun uploadsThreeSegmentsAtATimeInitialisationFirst() = runTest {
        world().use { world ->
            val third = CompletableDeferred<Unit>()
            val gate = CountDownLatch(1)
            val inside = AtomicInteger()
            val most = AtomicInteger()
            world.storageReply = {
                val current = inside.incrementAndGet()
                most.accumulateAndGet(current, ::maxOf)
                if (current == 3) third.complete(Unit)
                gate.await()
                inside.decrementAndGet()
                Reply(200)
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = true)
            uploads.begin(recording)
            for (index in 0..4) write(uploads, recording.id, video(index))
            for (index in 0..4) write(uploads, recording.id, audio(index))
            third.await()
            val uploading = RecordedSegment.State.UPLOADING
            assertEquals(
                setOf(
                    "segments/video/init.mp4",
                    "segments/audio/init.mp4",
                    "segments/video/segment_001.m4s",
                ),
                uploads
                    .job(recording.id)
                    ?.segments
                    .orEmpty()
                    .filter { it.state == uploading }
                    .map { it.subpath }
                    .toSet(),
            )
            assertEquals(3, world.storage.requests.size)
            gate.countDown()
            uploads.awaitUploaded(recording.id, 5 * 48)
            assertEquals(3, most.get())
            assertEquals(10, world.storage.requests.size)
        }
    }

    @Test
    fun aSiblingUploadCannotRetryARefusedSegmentEarly() = runBlocking {
        val clock = TestScope(UnconfinedTestDispatcher())
        try {
            clock.world().use { world ->
                val attempts = CopyOnWriteArrayList<Long>()
                world.storageReply = { request ->
                    val init = request.path == "/segments/video/init.mp4"
                    if (init) attempts += clock.testScheduler.currentTime
                    if (init && attempts.size == 1) Reply(503) else Reply(200)
                }
                val uploads = world.uploads(clock.backgroundScope)
                val job = recording(false).copy(capId = "cap_rec")
                uploads.begin(job)
                write(uploads, job.id, video(0))
                uploads.awaitJob(job.id) { it.segments.first().attempts == 1 }
                write(uploads, job.id, video(1))
                val pending = RecordedSegment.State.PENDING
                assertEquals(pending, uploads.job(job.id)?.segments?.first()?.state)
                uploads.awaitUploaded(job.id, 32)
                uploads.finish(job.id, durationSeconds = 2.0)
                clock.testScheduler.advanceTimeBy(499)
                assertEquals(pending, uploads.job(job.id)?.segments?.first()?.state)
                assertEquals(listOf(0L), attempts.toList())
                clock.testScheduler.advanceTimeBy(1)
                clock.testScheduler.runCurrent()
                uploads.awaitNoUnfinishedJobs()
                assertEquals(listOf(0L, 500L), attempts.toList())
                assertEquals(1, world.completed.size)
            }
        } finally {
            clock.backgroundScope.cancel()
        }
    }

    @Test
    fun retriesWaitLongerEachTimeUpToThirtySeconds() = runTest {
        assertEquals(
            listOf(0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 30.0, 30.0, 30.0).map { it.seconds },
            (1..9).map(RecordingUploads::retryDelay),
        )
        world().use { world ->
            val createdAt = CopyOnWriteArrayList<Long>()
            val linksAt = CopyOnWriteArrayList<Long>()
            world.apiReply = { request ->
                when {
                    request.path == "/api/mobile/recordings" -> {
                        createdAt += testScheduler.currentTime
                        if (createdAt.size <= 7) Reply(503) else null
                    }
                    request.path.endsWith("/segments/targets") -> {
                        linksAt += testScheduler.currentTime
                        if (linksAt.size == 1) Reply(503) else null
                    }
                    else -> null
                }
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            uploads.events.first { it is RecordingUploadEvent.Created }
            assertEquals(
                listOf(0L, 500, 1_500, 3_500, 7_500, 15_500, 31_500, 61_500),
                createdAt.toList(),
            )

            write(uploads, recording.id, video(0))
            uploads.awaitUploaded(recording.id, 32)
            assertEquals(2, linksAt.size)
            assertTrue("a success starts the waits again", linksAt[1] - createdAt.last() < 30_000)
        }
    }

    @Test
    fun aLinkOlderThanTwentyFiveMinutesIsFetchedAgain() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            write(uploads, recording.id, video(0))
            uploads.awaitUploaded(recording.id, 32)
            assertEquals(1, world.targetCalls.size)
            assertTrue("segments/video/segment_002.m4s" in world.targetCalls[0])

            delay(24.minutes)
            write(uploads, recording.id, video(1))
            uploads.awaitUploaded(recording.id, 64)
            assertEquals(1, world.targetCalls.size)

            delay(2.minutes)
            write(uploads, recording.id, video(2))
            uploads.awaitUploaded(recording.id, 96)
            assertEquals(2, world.targetCalls.size)
            assertTrue("segments/video/segment_002.m4s" in world.targetCalls[1])
            assertEquals(3, world.storage.requests.size)
        }
    }

    @Test
    fun storageRefusingASegmentTwentyTimesFailsTheRecording() = runTest {
        for ((status, linkRequests) in listOf(403 to 20, 500 to 1)) {
            world().use { world ->
                world.storageReply = { Reply(status) }
                val uploads = world.uploads(backgroundScope)
                val recording = recording(hasAudio = false)
                uploads.begin(recording)
                write(uploads, recording.id, video(0))
                val failed = uploads.events.first { it is RecordingUploadEvent.Failed }
                val message = "Storage kept refusing part of the recording. Try again later."
                assertEquals(message, (failed as RecordingUploadEvent.Failed).message)
                assertEquals(20, world.storage.requests.size)
                assertEquals(linkRequests, world.targetCalls.size)
                val job = uploads.job(recording.id)
                assertEquals(RecordingJob.Phase.FAILED, job?.phase)
                assertEquals(listOf(20), job?.segments?.map { it.attempts })
                assertEquals(RecordingJob.Phase.FAILED, world.savedJob(recording.id)?.phase)
                assertEquals(message, world.savedJob(recording.id)?.failure)
                assertEquals(RecordingProblem.TEMPORARY, world.savedJob(recording.id)?.problem)
                assertTrue(File(uploads.directory(recording.id), "video_init.mp4").exists())
            }
        }
    }

    @Test
    fun losingTheNetworkNeverFailsTheRecording() = runTest {
        world().use { world ->
            val online = AtomicBoolean(false)
            val dropped = AtomicInteger()
            val longEnough = CompletableDeferred<Unit>()
            world.storageReply = {
                if (online.get()) {
                    Reply(200)
                } else {
                    if (dropped.incrementAndGet() == 3 * 25) longEnough.complete(Unit)
                    null
                }
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            for (index in 0..2) write(uploads, recording.id, video(index))
            longEnough.await()
            val waiting = uploads.job(recording.id)
            assertEquals(RecordingJob.Phase.RECORDING, waiting?.phase)
            assertEquals(listOf(0, 0, 0), waiting?.segments?.map { it.attempts })
            assertTrue(testScheduler.currentTime >= 60_000)

            online.set(true)
            uploads.awaitUploaded(recording.id, 96)
            uploads.finish(recording.id, durationSeconds = 4.0)
            uploads.events.first { it is RecordingUploadEvent.Completed }
            assertEquals(1, world.completed.size)
        }
    }

    @Test
    fun aRecordingOverTheFreeLimitFailsWithTheUpgradeMessage() = runTest {
        world().use { world ->
            world.apiReply = { if (it.path.endsWith("/complete")) Reply(403) else null }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            for (index in 0..1) write(uploads, recording.id, video(index))
            uploads.dismissFailed(recording.id)
            assertEquals(RecordingJob.Phase.RECORDING, uploads.job(recording.id)?.phase)

            uploads.finish(recording.id, durationSeconds = 400.0)
            val failed = uploads.events.first { it is RecordingUploadEvent.Failed }
            assertEquals(
                "Recordings on the free plan can be up to 5 minutes. " +
                    "Upgrade to Cap Pro for longer ones.",
                (failed as RecordingUploadEvent.Failed).message,
            )
            assertEquals(RecordingJob.Phase.FAILED, failed.job.phase)
            assertEquals(RecordingProblem.PLAN, failed.job.problem)
            assertEquals(1, world.api.requests.count { it.path.endsWith("/complete") })
            assertEquals(listOf(recording.id), uploads.jobs.map { it.id })

            uploads.dismissFailed(recording.id)
            assertNull(uploads.job(recording.id))
            assertFalse(File(world.root, recording.id).exists())
        }
    }

    @Test
    fun completionIsTriedAgainWhenCapIsUnavailable() = runTest {
        world().use { world ->
            val attempts = AtomicInteger()
            world.apiReply = {
                if (it.path.endsWith("/complete") && attempts.incrementAndGet() <= 2) Reply(503)
                else null
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            for (index in 0..1) write(uploads, recording.id, video(index))
            uploads.finish(recording.id, durationSeconds = 2.0)
            val done = uploads.events.first { it is RecordingUploadEvent.Completed }
            assertEquals(
                RecordingJob.Phase.COMPLETED,
                (done as RecordingUploadEvent.Completed).job.phase,
            )
            assertEquals(3, attempts.get())
            assertEquals(1, world.completed.size)
            assertEquals(2, world.storage.requests.size)
        }
    }

    @Test
    fun aMissingSegmentFileFailsTheRecording() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            uploads.add(video(0), recording.id)
            val failed = uploads.events.first { it is RecordingUploadEvent.Failed }
            assertEquals(
                "Part of the recording is missing, so it can't be finished.",
                (failed as RecordingUploadEvent.Failed).message,
            )
            assertTrue(world.storage.requests.isEmpty())
        }
    }

    @Test
    fun tryingAgainAfterAMissingSegmentUploadsItOnceTheFileIsBack() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            uploads.add(video(0), recording.id)
            uploads.events.first { it is RecordingUploadEvent.Failed }

            File(uploads.directory(recording.id), video(0).fileName).writeBytes(ByteArray(32) { 7 })
            uploads.retry(recording.id)
            assertEquals(
                listOf(RecordedSegment.State.PENDING),
                uploads.job(recording.id)?.segments?.map { it.state },
            )
            uploads.awaitUploaded(recording.id, 32)
            assertEquals(1, world.storage.requests.size)
        }
    }

    @Test
    fun discardingWhileTheCapIsBeingCreatedDeletesIt() = runTest {
        world().use { world ->
            val arrived = CompletableDeferred<Unit>()
            val gate = CountDownLatch(1)
            val deleted = CompletableDeferred<String>()
            world.apiReply = { request ->
                if (request.path == "/api/mobile/recordings") {
                    arrived.complete(Unit)
                    gate.await()
                } else if (request.method == "DELETE") {
                    deleted.complete(request.path)
                }
                null
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            arrived.await()
            assertNull(uploads.discard(recording.id))
            gate.countDown()
            assertEquals("/api/mobile/caps/cap_rec", deleted.await())
            assertNull(uploads.job(recording.id))
            assertFalse(File(world.root, recording.id).exists())
            assertEquals(2, world.api.requests.size)
        }
    }

    @Test
    fun aPumpHoldingTheJobFromBeforeTheCapWasCreatedDoesNotCreateAnother() = runTest {
        world().use { world ->
            val arrived = CompletableDeferred<Unit>()
            val answer = CompletableDeferred<Unit>()
            world.apiReply = { request ->
                if (request.path == "/api/mobile/recordings") {
                    arrived.complete(Unit)
                    runBlocking { answer.await() }
                }
                null
            }
            val stalePump = "stale pump"
            val staleJobRead = CompletableDeferred<Unit>()
            val resume = CompletableDeferred<Unit>()
            val process = world.process(backgroundScope)
            val uploads =
                world.uploads(process) {
                    if (Thread.currentThread().name == stalePump) {
                        staleJobRead.complete(Unit)
                        runBlocking { resume.await() }
                    }
                    testCredentials.userId
                }
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            arrived.await()
            val finishing =
                thread(name = stalePump) { uploads.finish(recording.id, durationSeconds = 2.0) }
            staleJobRead.await()
            answer.complete(Unit)
            uploads.events.first { it is RecordingUploadEvent.Created }
            resume.complete(Unit)
            finishing.join()
            assertTrue(process.coroutineContext.job.children.none())

            for (index in 0..1) write(uploads, recording.id, video(index))
            uploads.events.first { it is RecordingUploadEvent.Completed }
            assertEquals(1, world.api.requests.count { it.path == "/api/mobile/recordings" })
            assertEquals(1, world.completed.size)
        }
    }

    @Test
    fun anIncompleteAnswerForLinksIsAskedAgainAfterAWait() = runTest {
        world().use { world ->
            val askedAt = CopyOnWriteArrayList<Long>()
            val askedTwice = CompletableDeferred<Unit>()
            world.apiReply = { request ->
                if (request.path.endsWith("/segments/targets")) {
                    askedAt += testScheduler.currentTime
                    if (askedAt.size == 2) askedTwice.complete(Unit)
                    if (askedAt.size == 1) Reply(200, """{"uploads":{}}""") else null
                } else {
                    null
                }
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            askedTwice.await()
            assertEquals(listOf(0L, 500), askedAt.toList())
            write(uploads, recording.id, video(0))
            uploads.awaitUploaded(recording.id, 32)
            assertEquals(2, askedAt.size)
        }
    }

    @Test
    fun aRecordingCutShortByACrashIsFinishedOnRelaunch() = runTest {
        world().use { world ->
            val recording = recording(hasAudio = false)
            val process = world.process(backgroundScope)
            val uploads = world.uploads(process)
            RecordingUploads.markActive(recording.id, true)
            uploads.begin(recording)
            for (index in 0..2) write(uploads, recording.id, video(index))
            uploads.awaitUploaded(recording.id, 96)
            delay(1200.milliseconds)
            process.cancel()
            RecordingUploads.markActive(recording.id, false)

            val relaunched = world.uploads(backgroundScope)
            assertEquals(3, relaunched.job(recording.id)?.segments?.size)
            relaunched.resumeAll()
            val told = relaunched.feed.first { it is RecordingUploadEvent.Recovered }
            assertEquals(4.0, (told as RecordingUploadEvent.Recovered).job.durationSeconds)
            relaunched.awaitNoUnfinishedJobs()
            val completion: RecordingCompletion =
                CapJson.json.decodeFromJsonElement(world.completed.single())
            assertEquals(4.0, completion.durationSeconds, 0.0)
            assertEquals(2, completion.videoSegments.size)
            assertTrue(completion.audioSegments.isEmpty())
            assertEquals(3, world.storage.requests.size)
            assertEquals(1, world.api.requests.count { it.path == "/api/mobile/recordings" })
        }
    }

    @Test
    fun discardingTheLastUnfinishedJobEndsTheWaitForUnfinishedJobs() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope, userId = null)
            val recording = recording(hasAudio = true)
            uploads.begin(recording)
            val waiting = async { uploads.awaitNoUnfinishedJobs() }
            testScheduler.advanceUntilIdle()
            assertFalse(waiting.isCompleted)

            uploads.discard(recording.id)
            waiting.await()

            assertEquals(emptyList<RecordingJob>(), uploads.jobs)
            uploads.discard(recording.id)
            uploads.awaitNoUnfinishedJobs()
        }
    }

    @Test
    fun theWaitForUnfinishedJobsEndsWhileSomethingElseCollectsTheEvents() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope, userId = null)
            val recording = recording(hasAudio = true)
            uploads.begin(recording)
            val saved = uploads.job(recording.id)
            val collected = mutableListOf<RecordingUploadEvent>()
            backgroundScope.launch { uploads.events.collect { collected += it } }
            val waiting = async { uploads.awaitNoUnfinishedJobs() }
            testScheduler.advanceUntilIdle()
            assertFalse(waiting.isCompleted)

            uploads.discard(recording.id)
            waiting.await()

            testScheduler.advanceUntilIdle()
            assertEquals(listOf(RecordingUploadEvent.Discarded(checkNotNull(saved))), collected)
        }
    }

    @Test
    fun aCrashedRecordingWithNothingSavedIsDiscardedWithItsCap() = runTest {
        world().use { world ->
            val recording = recording(hasAudio = false)
            val process = world.process(backgroundScope)
            val uploads = world.uploads(process)
            uploads.begin(recording)
            uploads.events.first { it is RecordingUploadEvent.Created }
            write(uploads, recording.id, video(0))
            process.cancel()

            val relaunched = world.uploads(backgroundScope)
            assertEquals("cap_rec", relaunched.job(recording.id)?.capId)
            assertEquals(listOf(0), relaunched.job(recording.id)?.segments?.map { it.index })
            relaunched.resumeAll()
            assertNull(relaunched.job(recording.id))
            assertFalse(File(world.root, recording.id).exists())
            assertEquals(
                listOf("/api/mobile/caps/cap_rec"),
                world.api.requests.filter { it.method == "DELETE" }.map { it.path },
            )
            assertTrue(world.completed.isEmpty())
        }
    }

    @Test
    fun aSegmentFinishedJustBeforeACrashIsKept() = runTest {
        world().use { world ->
            val recording = recording(hasAudio = false)
            val process = world.process(backgroundScope)
            val uploads = world.uploads(process)
            uploads.begin(recording)
            uploads.events.first { it is RecordingUploadEvent.Created }
            for (index in 0..1) write(uploads, recording.id, video(index))
            process.cancel()

            val relaunched = world.uploads(backgroundScope)
            assertEquals(listOf(0, 1), relaunched.job(recording.id)?.segments?.map { it.index })
            relaunched.resumeAll()
            relaunched.events.first { it is RecordingUploadEvent.Completed }
            val completion: RecordingCompletion =
                CapJson.json.decodeFromJsonElement(world.completed.single())
            assertEquals(2.0, completion.durationSeconds, 0.0)
            assertEquals(listOf(1), completion.videoSegments.map { it.index })
            assertTrue(world.api.requests.none { it.method == "DELETE" })
        }
    }

    @Test
    fun aRecordingStillBeingCapturedIsLeftAlone() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = true)
            RecordingUploads.markActive(recording.id, true)
            try {
                uploads.begin(recording)
                for (index in 0..1) {
                    write(uploads, recording.id, video(index))
                    write(uploads, recording.id, audio(index))
                }
                uploads.awaitUploaded(recording.id, 96)
                uploads.resumeAll()
                assertEquals(RecordingJob.Phase.RECORDING, uploads.job(recording.id)?.phase)
            } finally {
                RecordingUploads.markActive(recording.id, false)
            }
            uploads.resumeAll()
            uploads.events.first { it is RecordingUploadEvent.Completed }
            val completion: RecordingCompletion =
                CapJson.json.decodeFromJsonElement(world.completed.single())
            assertEquals(2.0, completion.durationSeconds, 0.0)
            assertEquals(listOf(1), completion.videoSegments.map { it.index })
            assertEquals(listOf(1), completion.audioSegments.map { it.index })
        }
    }

    @Test
    fun aRelaunchPicksUpWhereTheUploadStopped() = runTest {
        world().use { world ->
            val midUpload =
                listOf(
                    video(0).copy(state = RecordedSegment.State.UPLOADED),
                    video(1).copy(state = RecordedSegment.State.UPLOADING),
                    video(2),
                )
            val uploading =
                recording(hasAudio = false)
                    .copy(
                        capId = "cap_a",
                        phase = RecordingJob.Phase.UPLOADING,
                        segments = midUpload,
                        durationSeconds = 4.0,
                    )
            val completing =
                recording(hasAudio = false)
                    .copy(
                        capId = "cap_b",
                        phase = RecordingJob.Phase.COMPLETING,
                        segments =
                            (0..1).map { video(it).copy(state = RecordedSegment.State.UPLOADED) },
                        durationSeconds = 2.0,
                    )
            world.save(uploading, midUpload[1], midUpload[2])
            world.save(completing)

            val uploads = world.uploads(backgroundScope)
            assertEquals(RecordingJob.Phase.COMPLETING, uploads.job(completing.id)?.phase)
            assertTrue(world.api.requests.isEmpty())
            uploads.resumeAll()
            uploads.events.first { uploads.jobs.isEmpty() }
            assertEquals(
                listOf("/segments/video/segment_001.m4s", "/segments/video/segment_002.m4s"),
                world.storage.requests.map { it.path }.sorted(),
            )
            assertEquals(
                listOf(
                    "/api/mobile/recordings/cap_a/complete",
                    "/api/mobile/recordings/cap_b/complete",
                ),
                world.api.requests.map { it.path }.filter { it.endsWith("/complete") }.sorted(),
            )
            assertTrue(world.api.requests.none { it.path == "/api/mobile/recordings" })
            assertFalse(File(world.root, uploading.id).exists())
            assertFalse(File(world.root, completing.id).exists())
        }
    }

    @Test
    fun aRecoveredRecordingWaitsForItsAccountToSignIn() = runTest {
        world().use { world ->
            val segments = (0..2).map(::video)
            val crashed = recording(hasAudio = false).copy(capId = "cap_rec", segments = segments)
            world.save(crashed, *segments.toTypedArray())
            val signedOut = world.uploads(backgroundScope, userId = null)
            signedOut.resumeAll()
            val saved = world.savedJob(crashed.id)
            assertEquals(RecordingJob.Phase.UPLOADING, saved?.phase)
            assertEquals(4.0, saved?.durationSeconds)
            assertTrue(world.api.requests.isEmpty())
            assertTrue(world.storage.requests.isEmpty())
        }
    }

    @Test
    fun aFailedUploadKeepsTheWritersFinalSegmentsForRetryAfterRelaunch() = runTest {
        world().use { world ->
            val failed =
                recording(hasAudio = false)
                    .copy(phase = RecordingJob.Phase.FAILED, failure = "Upload failed")
            world.save(failed)
            val uploads = world.uploads(backgroundScope)
            RecordingUploads.markActive(failed.id, true)
            try {
                write(uploads, failed.id, video(0))
                write(uploads, failed.id, video(1))
                uploads.finish(failed.id, 2.0)
                uploads.add(video(2), failed.id)
                uploads.finish(failed.id, 4.0)
            } finally {
                RecordingUploads.markActive(failed.id, false)
            }

            val restored = world.uploads(backgroundScope)
            restored.resumeAll()
            val job = checkNotNull(restored.job(failed.id))
            assertEquals(listOf(video(0), video(1)), job.segments)
            assertEquals(2.0, job.durationSeconds)
            assertEquals(RecordingJob.Phase.FAILED, job.phase)
            assertTrue(world.api.requests.isEmpty())
            restored.retry(job.id)
            restored.events.first { it is RecordingUploadEvent.Completed }
            assertEquals(2, world.storage.requests.size)
            assertEquals(1, world.completed.size)
        }
    }

    @Test
    fun aDifferentAccountCannotRetryOrDiscardAFailedUpload() = runTest {
        world().use { world ->
            val failed =
                recording(hasAudio = false)
                    .copy(phase = RecordingJob.Phase.FAILED, failure = "Upload failed")
            world.save(failed)
            val uploads = world.uploads(backgroundScope, userId = "other")
            val original = checkNotNull(world.savedJob(failed.id))
            uploads.retry(failed.id)
            assertEquals(original, uploads.job(failed.id))
            uploads.dismissFailed(failed.id)
            assertEquals(original, world.savedJob(failed.id))
            assertTrue(world.api.requests.isEmpty())
        }
    }

    @Test
    fun aFailedRecordingIsStillThereAfterARelaunch() = runTest {
        world().use { world ->
            val failed =
                recording(hasAudio = false)
                    .copy(
                        capId = "cap_rec",
                        phase = RecordingJob.Phase.FAILED,
                        failure = "Nothing was recorded.",
                    )
            world.save(failed)
            val uploads = world.uploads(backgroundScope)
            uploads.resumeAll()
            assertEquals(listOf(failed.id), uploads.jobs.map { it.id })
            assertEquals(RecordingJob.Phase.FAILED, uploads.job(failed.id)?.phase)
            assertEquals("Nothing was recorded.", uploads.job(failed.id)?.failure)
            assertTrue(world.api.requests.isEmpty())

            uploads.dismissFailed(failed.id)
            assertNull(uploads.job(failed.id))
            assertFalse(File(world.root, failed.id).exists())
        }
    }

    @Test
    fun aFolderWithoutAReadableRecordIsRemovedOnceItIsStale() = runTest {
        world().use { world ->
            fun folder(name: String, record: String?, secondsOld: Long): File {
                val directory = File(world.root, name).apply { mkdirs() }
                val files =
                    mutableListOf(File(directory, "video_init.mp4").apply { writeText("x") })
                if (record != null) files += File(directory, "job.json").apply { writeText(record) }
                val modified = world.start.minusSeconds(secondsOld).toEpochMilli()
                for (file in files + directory) assertTrue(file.setLastModified(modified))
                return directory
            }
            val waiting = recording(hasAudio = false)
            val record = CapJson.json.encodeToString(waiting)
            val stale = folder("stale", record = null, secondsOld = 31)
            val fresh = folder("fresh", record = null, secondsOld = 29)
            val unreadable = folder("unreadable", record = "{", secondsOld = 31)
            val misplaced = folder("misplaced", record, secondsOld = 31)
            val kept = folder(waiting.id, record, secondsOld = 3600)

            val uploads = world.uploads(backgroundScope)
            assertFalse(stale.exists())
            assertTrue(fresh.exists())
            assertFalse(unreadable.exists())
            assertFalse(misplaced.exists())
            assertTrue(kept.exists())
            assertEquals(listOf(waiting.id), uploads.jobs.map { it.id })
        }
    }

    @Test
    fun thePictureOutlivesTheUploadedSegmentsAndGoesWithTheNextRecording() = runTest {
        world().use { world ->
            val threads = CoroutineScope(Dispatchers.IO + Job())
            try {
                val uploads = world.uploads(threads)
                val recording = recording(hasAudio = false)
                val completed =
                    async(start = CoroutineStart.UNDISPATCHED) {
                        uploads.events.first { it is RecordingUploadEvent.Completed }
                    }
                uploads.begin(recording)
                for (index in 0..4) write(uploads, recording.id, video(index, bytes = 30L + index))
                uploads.finish(recording.id, durationSeconds = 8.0)
                completed.await()

                assertFalse(File(world.root, recording.id).exists())
                assertEquals(30L + 32L, checkNotNull(uploads.picture(recording.id)).length())

                uploads.begin(recording(hasAudio = false))
                assertNull(uploads.picture(recording.id))
            } finally {
                threads.cancel()
            }
        }
    }

    @Test
    fun aRecordingThatBeganInCapIsPicturedByItsFirstPieceWithoutIt() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            write(uploads, recording.id, video(0, bytes = 30))
            for (index in 1..5) {
                write(
                    uploads,
                    recording.id,
                    video(index, bytes = 30L + index),
                    showsCap = index < 4,
                )
            }

            assertEquals(30L + 34L, checkNotNull(uploads.picture(recording.id)).length())
        }
    }

    @Test
    fun discardingARecordingDiscardsItsPicture() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            write(uploads, recording.id, video(0))
            write(uploads, recording.id, video(1))
            assertNotNull(uploads.picture(recording.id))

            uploads.discard(recording.id)

            assertNull(uploads.picture(recording.id))
        }
    }

    @Test
    fun uploadsALongRecordingOnRealThreads() = runTest {
        world().use { world ->
            val inside = AtomicInteger()
            val most = AtomicInteger()
            world.storageReply = {
                most.accumulateAndGet(inside.incrementAndGet(), ::maxOf)
                inside.decrementAndGet()
                Reply(200)
            }
            val threads = CoroutineScope(Dispatchers.IO + Job())
            try {
                val uploads = world.uploads(threads)
                val recording = recording(hasAudio = true)
                val completed =
                    async(start = CoroutineStart.UNDISPATCHED) {
                        uploads.events.first { it is RecordingUploadEvent.Completed }
                    }
                uploads.begin(recording)
                for (index in 0..40) {
                    write(uploads, recording.id, video(index))
                    write(uploads, recording.id, audio(index))
                }
                uploads.finish(recording.id, durationSeconds = 80.0)
                completed.await()
                val completion: RecordingCompletion =
                    CapJson.json.decodeFromJsonElement(world.completed.single())
                assertEquals((1..40).toList(), completion.videoSegments.map { it.index })
                assertEquals((1..40).toList(), completion.audioSegments.map { it.index })
                assertEquals(41 * 48L, completion.totalBytes)
                assertEquals(82, world.storage.requests.size)
                assertTrue(most.get() <= 3)
                assertFalse(File(world.root, recording.id).exists())
            } finally {
                threads.cancel()
            }
        }
    }

    private suspend fun RecordingUploads.awaitFailure(): RecordingJob =
        (events.first { it is RecordingUploadEvent.Failed } as RecordingUploadEvent.Failed).job

    @Test
    fun aRecordingWhoseCapWasDeletedGoesUpWholeAsANewCap() = runTest {
        world().use { world ->
            val caps = AtomicInteger()
            world.apiReply = {
                when {
                    it.path == "/api/mobile/recordings" -> {
                        val id = "cap_${caps.incrementAndGet()}"
                        Reply(200, """{"id":"$id","shareUrl":"https://cap.so/s/$id"}""")
                    }
                    "/cap_1/" in it.path && it.path.endsWith("/complete") -> Reply(404)
                    else -> null
                }
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = true)
            uploads.begin(recording)
            for (index in 0..2) {
                write(uploads, recording.id, video(index))
                write(uploads, recording.id, audio(index))
            }
            uploads.finish(recording.id, durationSeconds = 4.0)
            val failed = uploads.awaitFailure()
            assertEquals(RecordingProblem.CAP_GONE, failed.problem)
            assertFalse(RecordingProblem.CAP_GONE.canRetry)
            assertEquals(RecordingProblem.CAP_GONE, world.savedJob(recording.id)?.problem)
            assertEquals(1, world.api.requests.count { it.path.endsWith("/complete") })

            val relaunched = world.uploads(backgroundScope)
            assertTrue("every piece is still on the phone", relaunched.isWhole(recording.id))
            assertEquals(
                listOf((0..2).map { video(it).fileName }, (0..2).map { audio(it).fileName }),
                relaunched.playable(recording.id).map { track -> track.map { it.name } },
            )
            assertTrue(relaunched.startOver(recording.id))
            val done = relaunched.events.first { it is RecordingUploadEvent.Completed }
            assertEquals("cap_2", (done as RecordingUploadEvent.Completed).job.capId)
            assertEquals("https://cap.so/s/cap_2", done.job.shareUrl)
            assertNull(done.job.problem)
            assertEquals(2 * 6, world.storage.requests.size)
            val completion: RecordingCompletion =
                CapJson.json.decodeFromJsonElement(world.completed.single())
            assertEquals(listOf(1, 2), completion.videoSegments.map { it.index })
            assertEquals(listOf(1, 2), completion.audioSegments.map { it.index })
            assertTrue(
                "a Cap that isn't theirs any more is left alone",
                world.api.requests.none { it.method == "DELETE" },
            )
        }
    }

    @Test
    fun aRecordingItsOrganisationNoLongerTakesGoesToWhereThePersonIsNow() = runTest {
        world().use { world ->
            world.apiReply = {
                if (it.path == "/api/mobile/recordings" && "organizationId" in it.json) Reply(403)
                else null
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false).copy(organizationId = "org_left")
            uploads.begin(recording)
            val failed = uploads.awaitFailure()
            assertEquals(RecordingProblem.REFUSED, failed.problem)
            assertEquals("You no longer have access to where this was going.", failed.failure)
            assertFalse(
                "nothing recorded, nothing to upload",
                uploads.startOver(recording.id),
            )
            RecordingUploads.markActive(recording.id, true)
            for (index in 0..1) write(uploads, recording.id, video(index))
            RecordingUploads.markActive(recording.id, false)
            assertTrue(uploads.startOver(recording.id))
            val done = uploads.events.first { it is RecordingUploadEvent.Completed }
            assertNull((done as RecordingUploadEvent.Completed).job.organizationId)
        }
    }

    @Test
    fun noSpaceLeftForTheCapIsSaidAtOnceAndTryingAgainWorksOnceThereIs() = runTest {
        for (status in listOf(402, 413, 507)) {
            world().use { world ->
                world.storageReply = { Reply(status) }
                val uploads = world.uploads(backgroundScope)
                val recording = recording(hasAudio = false)
                uploads.begin(recording)
                write(uploads, recording.id, video(0))
                val failed = uploads.awaitFailure()
                assertEquals(RecordingProblem.PLAN, failed.problem)
                assertEquals("There's no space left where this Cap is stored.", failed.failure)
                assertEquals("$status isn't asked twice", 1, world.storage.requests.size)
                assertFalse(uploads.startOver(recording.id))

                world.storageReply = { Reply(200) }
                assertTrue(uploads.retry(recording.id))
                uploads.awaitUploaded(recording.id, 32)
                assertNull(uploads.job(recording.id)?.problem)
            }
        }
    }

    @Test
    fun aRecordingWhoseFolderWasDeletedGoesToTheLibrary() = runTest {
        world().use { world ->
            world.apiReply = {
                if (it.path == "/api/mobile/recordings" && "folderId" in it.json) Reply(404)
                else null
            }
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false).copy(folderId = "folder_gone")
            uploads.begin(recording)
            for (index in 0..1) write(uploads, recording.id, video(index))
            uploads.finish(recording.id, durationSeconds = 2.0)
            val done = uploads.events.first { it is RecordingUploadEvent.Completed }
            assertNull((done as RecordingUploadEvent.Completed).job.folderId)
        }
    }

    @Test
    fun aPhoneRunningShortKeepsTheStartOfTheRecordingAndThenNothingItHasUploaded() = runTest {
        world().use { world ->
            val uploads = world.uploads(backgroundScope)
            val recording = recording(hasAudio = false)
            uploads.begin(recording)
            val names = (0..4).map { video(it).fileName }
            suspend fun upload(index: Int) {
                write(uploads, recording.id, video(index))
                uploads.awaitUploaded(recording.id, 32L * (index + 1))
                delay(5.seconds)
            }
            fun left() = names.filter { File(uploads.directory(recording.id), it).exists() }

            for (index in 0..2) upload(index)
            assertEquals(names.take(3), left())
            assertTrue(uploads.isWhole(recording.id))

            world.free = RecordingUploads.ROOMY_BYTES - 1
            upload(3)
            assertEquals(names.take(3), left())
            assertFalse(uploads.isWhole(recording.id))
            assertEquals(
                listOf(names.take(3)),
                uploads.playable(recording.id).map { it.map(File::getName) },
            )

            world.free = RecordingUploads.TIGHT_BYTES - 1
            upload(4)
            assertEquals(emptyList<String>(), left())
            assertEquals(emptyList<List<File>>(), uploads.playable(recording.id))
        }
    }

    @Test
    fun aFailedRecordingIsNeverGivenUpForRoom() = runTest {
        world().use { world ->
            val kept = (0..1).map { video(it).copy(state = RecordedSegment.State.UPLOADED) }
            val failed =
                recording(false)
                    .copy(
                        capId = "cap_rec",
                        segments = kept,
                        phase = RecordingJob.Phase.FAILED,
                        problem = RecordingProblem.CAP_GONE,
                    )
            world.save(failed, *kept.toTypedArray())
            world.free = 0
            val uploads = world.uploads(backgroundScope)
            val other = recording(hasAudio = false)
            uploads.begin(other)
            write(uploads, other.id, video(0))
            uploads.awaitUploaded(other.id, 32)
            delay(5.seconds)
            assertFalse(File(uploads.directory(other.id), video(0).fileName).exists())
            assertTrue(uploads.isWhole(failed.id))
        }
    }

    @Test
    fun onlyTheServersAnswerDecidesWhetherTryingAgainCanHelp() {
        val waits =
            listOf(
                CapApiError.Offline,
                CapApiError.TimedOut,
                CapApiError.RateLimited,
                CapApiError.MissingSession,
                CapApiError.Transport("reset"),
                CapApiError.Server(503),
            )
        for (error in waits) assertNull("$error", RecordingProblem.of(error, hasCap = true))
        val answers =
            mapOf(
                404 to RecordingProblem.CAP_GONE,
                410 to RecordingProblem.CAP_GONE,
                403 to RecordingProblem.REFUSED,
                400 to RecordingProblem.REFUSED,
                402 to RecordingProblem.PLAN,
                413 to RecordingProblem.PLAN,
                507 to RecordingProblem.PLAN,
                401 to RecordingProblem.TEMPORARY,
            )
        for ((status, problem) in answers) {
            val error = checkNotNull(CapApiError.from(status))
            assertEquals("$status", problem, RecordingProblem.of(error, hasCap = true))
        }
        for (problem in RecordingProblem.entries - RecordingProblem.INCOMPLETE) {
            assertTrue("$problem has a way out", problem.canRetry != problem.canStartOver)
        }
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
private class World(private val test: TestScope, val root: File) : AutoCloseable {
    val start: Instant = Instant.parse("2026-12-01T10:00:00Z")

    val refuseOnce: MutableSet<String> = ConcurrentHashMap.newKeySet()
    val storageLog = CopyOnWriteArrayList<String>()
    val completed = CopyOnWriteArrayList<JsonObject>()
    val targetCalls = CopyOnWriteArrayList<List<String>>()

    @Volatile var free = RecordingUploads.ROOMY_BYTES

    @Volatile var storageReply: (StoredRequest) -> Reply? = { Reply(200) }

    @Volatile var apiReply: (RecordedRequest) -> Reply? = { null }

    val storage = StorageServer { request ->
        val refused = refuseOnce.remove(request.path)
        storageLog += "${request.method} ${request.path}" + if (refused) " 403" else ""
        if (refused) Reply(403) else storageReply(request)
    }

    val api = LoopbackServer { request -> apiReply(request) ?: answer(request) }

    private fun answer(request: RecordedRequest): Reply =
        when {
            request.path == "/api/mobile/recordings" ->
                Reply(200, """{"id":"cap_rec","shareUrl":"https://cap.so/s/cap_rec"}""")
            request.path.endsWith("/segments/targets") -> {
                val subpaths =
                    request.json.getValue("subpaths").jsonArray.map { it.jsonPrimitive.content }
                targetCalls += subpaths
                val uploads = buildJsonObject {
                    putJsonObject("uploads") {
                        for (subpath in subpaths) {
                            putJsonObject(subpath) {
                                put("type", "put")
                                put("url", "${storage.origin}/$subpath")
                                putJsonObject("headers") { put("Content-Type", "video/mp4") }
                            }
                        }
                    }
                }
                Reply(200, uploads.toString())
            }
            request.path.endsWith("/complete") -> {
                completed += request.json
                Reply(200, """{"success":true}""")
            }
            request.method == "DELETE" -> Reply(200, """{"success":true}""")
            else -> Reply(404)
        }

    fun uploads(
        scope: CoroutineScope,
        userId: String? = testCredentials.userId,
        currentUserId: () -> String? = { userId },
    ) =
        RecordingUploads(
            root,
            api.api(),
            UploadEngine(api.environment),
            currentUserId,
            scope,
            freeBytes = { free },
        ) {
            start.plusMillis(test.testScheduler.currentTime)
        }

    fun process(parent: CoroutineScope): CoroutineScope =
        CoroutineScope(parent.coroutineContext + Job(parent.coroutineContext[Job]))

    fun save(job: RecordingJob, vararg files: RecordedSegment) {
        val directory = File(root, job.id).apply { mkdirs() }
        File(directory, "job.json").writeText(CapJson.json.encodeToString(job))
        for (segment in files) {
            File(directory, segment.fileName).writeBytes(ByteArray(segment.bytes.toInt()) { 7 })
        }
    }

    fun savedJob(id: String): RecordingJob? =
        File(root, "$id/job.json")
            .takeIf { it.isFile }
            ?.let {
                CapJson.json.decodeFromString(it.readText())
            }

    override fun close() {
        api.close()
        storage.close()
    }
}

internal fun recordingFailure(block: () -> Unit): RecordingError {
    try {
        block()
    } catch (exception: RecordingException) {
        return exception.error
    }
    throw AssertionError("Expected a RecordingException")
}
