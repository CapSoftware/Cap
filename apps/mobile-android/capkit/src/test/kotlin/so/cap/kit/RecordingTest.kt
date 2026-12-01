package so.cap.kit

import java.time.Instant
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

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

internal fun recordingFailure(block: () -> Unit): RecordingError {
    try {
        block()
    } catch (exception: RecordingException) {
        return exception.error
    }
    throw AssertionError("Expected a RecordingException")
}
