package so.cap.mobile.services

import java.io.File
import kotlin.coroutines.CoroutineContext
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Runnable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.testTimeSource
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.PlanStatus
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploadEvent
import so.cap.kit.RecordingUploads
import so.cap.kit.UploadEngine
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.features.record.appliedLimit

@OptIn(ExperimentalCoroutinesApi::class)
class ScreenRecordingStopsTest {
    @get:Rule val folder = TemporaryFolder()

    @Test
    fun aScreenRecordingShowsTheLimitItsServiceAppliedNotTheSavedPlan() {
        val lifted = ScreenRecordingState.Recording(startedAt = 0, limit = null)
        val limited =
            ScreenRecordingState.Recording(startedAt = 0, limit = ScreenRecordingStops.FREE_LIMIT)

        assertNull(appliedLimit(false, lifted, ScreenRecordingStops.FREE_LIMIT))
        assertEquals(ScreenRecordingStops.FREE_LIMIT, appliedLimit(false, limited, null))
        assertEquals(
            ScreenRecordingStops.FREE_LIMIT,
            appliedLimit(true, null, ScreenRecordingStops.FREE_LIMIT),
        )
        assertNull(appliedLimit(false, null, ScreenRecordingStops.FREE_LIMIT))
    }

    @Test
    fun liftingTheLimitStopsReportingIt() = runTest {
        val stops = ScreenRecordingStops(backgroundScope, ScreenRecordingStops.FREE_LIMIT) {}
        assertEquals(ScreenRecordingStops.FREE_LIMIT, stops.limit)

        stops.lift()

        assertNull(stops.limit)
    }

    @Test
    fun theFirstStopEndsTheRecordingAndLaterOnesAreIgnored() = runTest {
        for (first in ScreenRecordingStop.entries) {
            val stopped = ArrayList<ScreenRecordingStop>()
            val stops =
                ScreenRecordingStops(backgroundScope, ScreenRecordingStops.FREE_LIMIT) {
                    stopped += it
                }
            stops.stop(first)
            ScreenRecordingStop.entries.forEach(stops::stop)
            advanceTimeBy(10.minutes)
            runCurrent()
            assertEquals(listOf(first), stopped)
            assertEquals(first, stops.reason)
        }
    }

    @Test
    fun theFreePlanStopsAtFiveMinutes() = runTest {
        val stopped = ArrayList<ScreenRecordingStop>()
        ScreenRecordingStops(backgroundScope, ScreenRecordingStops.FREE_LIMIT) { stopped += it }
        advanceTimeBy(300.seconds - 1.milliseconds)
        runCurrent()
        assertTrue(stopped.isEmpty())
        advanceTimeBy(1.milliseconds)
        runCurrent()
        assertEquals(listOf(ScreenRecordingStop.LIMIT), stopped)
    }

    @Test
    fun timeSpentPausedDoesNotCountTowardsTheFreeLimit() = runTest {
        val stopped = ArrayList<ScreenRecordingStop>()
        val stops =
            ScreenRecordingStops(backgroundScope, ScreenRecordingStops.FREE_LIMIT, testTimeSource) {
                stopped += it
            }
        advanceTimeBy(100.seconds)
        stops.pause()
        advanceTimeBy(10.minutes)
        runCurrent()
        assertTrue(stopped.isEmpty())
        stops.resume()
        advanceTimeBy(200.seconds - 1.milliseconds)
        runCurrent()
        assertTrue(stopped.isEmpty())
        advanceTimeBy(1.milliseconds)
        runCurrent()
        assertEquals(listOf(ScreenRecordingStop.LIMIT), stopped)
    }

    @Test
    fun aLimitLiftedWhilePausedStaysLiftedOnResume() = runTest {
        val stopped = ArrayList<ScreenRecordingStop>()
        val stops =
            ScreenRecordingStops(backgroundScope, ScreenRecordingStops.FREE_LIMIT, testTimeSource) {
                stopped += it
            }
        stops.pause()
        stops.lift()
        stops.resume()
        advanceTimeBy(1.hours)
        runCurrent()
        assertTrue(stopped.isEmpty())
    }

    @Test
    fun aPaidPlanHasNoLimit() = runTest {
        val stopped = ArrayList<ScreenRecordingStop>()
        val stops =
            ScreenRecordingStops(backgroundScope, ScreenRecordingStops.FREE_LIMIT) {
                stopped += it
            }
        advanceTimeBy(1.minutes)
        stops.lift()
        advanceTimeBy(2.hours)
        runCurrent()
        assertTrue(stopped.isEmpty())
        stops.stop(ScreenRecordingStop.APP)
        assertEquals(listOf(ScreenRecordingStop.APP), stopped)
    }

    @Test
    fun aSavedProPlanLiftsTheLimitWhenThePlanCannotBeFetched() = runBlocking {
        ApiServer({ Reply(503) }).use { server ->
            val api =
                CapApi(server.environment, "Cap-Android/test", credentials = { Samples.richie })
            assertTrue(screenRecordingIsUnlimited(api) { PlanStatus(true, "active") })
            assertFalse(screenRecordingIsUnlimited(api) { PlanStatus(false, null) })
            assertFalse(screenRecordingIsUnlimited(api) { null })
        }
    }

    @Test
    fun stoppingBeforeTheLimitCancelsIt() = runTest {
        val stopped = ArrayList<ScreenRecordingStop>()
        val stops =
            ScreenRecordingStops(backgroundScope, ScreenRecordingStops.FREE_LIMIT) {
                stopped += it
            }
        advanceTimeBy(10.seconds)
        stops.stop(ScreenRecordingStop.LOCKED)
        advanceTimeBy(10.minutes)
        runCurrent()
        assertEquals(listOf(ScreenRecordingStop.LOCKED), stopped)
    }

    @Test
    fun aRecordingUnderASecondIsDiscardedAndItsCapDeleted() = runBlocking {
        val deleted = CompletableDeferred<String>()
        recorder({ request ->
            if (request.method == "DELETE") {
                deleted.complete(request.path)
                ApiServer.json("""{"success":true}""")
            } else {
                created(request)
            }
        }) { uploads, api, job ->
            assertFalse(keepScreenRecording(uploads, api, job.id, 0.6))
            assertEquals("/api/mobile/caps/cap_rec", deleted.await())
            assertNull(uploads.job(job.id))
            assertFalse(File(uploads.root, job.id).exists())
        }
    }

    @Test
    fun aRecordingOfASecondIsKept() = runBlocking {
        recorder(::createdThenUnavailable) { uploads, api, job ->
            assertTrue(keepScreenRecording(uploads, api, job.id, 1.0))
            val kept = uploads.job(job.id)
            assertEquals(1.0, kept?.durationSeconds)
            assertEquals("cap_rec", kept?.capId)
        }
    }

    @Test
    fun aFailedScreenUploadKeepsItsRecordedVideo() = runBlocking {
        val video = RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 10)
        recorder(
            { Reply(404) },
            until = { it is RecordingUploadEvent.Failed },
            segments = listOf(video),
        ) { uploads, api, job ->
            RecordingUploads.markActive(job.id, true)
            assertTrue(concludeScreenRecording(uploads, api, job.id, 2.0))
            val kept = checkNotNull(uploads.job(job.id))
            assertEquals(RecordingJob.Phase.FAILED, kept.phase)
            assertEquals(listOf(video), kept.segments)
            assertFalse(RecordingUploads.isActive(job.id))
        }
    }

    @Test
    fun aRecordingWhoseCapCouldNotBeCreatedIsDiscardedNotKept() = runBlocking {
        recorder({ Reply(404) }, until = { it is RecordingUploadEvent.Failed }) { uploads, api, job
            ->
            assertFalse(keepScreenRecording(uploads, api, job.id, 4.0))
            assertNull(uploads.job(job.id))
            assertFalse(File(uploads.root, job.id).exists())
        }
    }

    @Test
    fun aRecordingBeingConcludedIsLeftAloneByResumeAll() = runBlocking {
        recorder(::createdThenUnavailable) { uploads, api, job ->
            RecordingUploads.markActive(job.id, true)
            val resumeFirst =
                object : CoroutineDispatcher() {
                    override fun dispatch(context: CoroutineContext, block: Runnable) {
                        runBlocking { uploads.resumeAll() }
                        Dispatchers.IO.dispatch(context, block)
                    }
                }

            assertTrue(concludeScreenRecording(uploads, api, job.id, 4.0, context = resumeFirst))
            assertEquals(4.0, uploads.job(job.id)?.durationSeconds)
            assertFalse(RecordingUploads.isActive(job.id))
        }
    }

    @Test
    fun aRecordingDiscardedBySignOutIsNotKept() = runBlocking {
        recorder(::created) { uploads, api, job ->
            uploads.discardAll()
            assertFalse(keepScreenRecording(uploads, api, job.id, 4.0))
            assertNull(uploads.job(job.id))
        }
    }

    private fun created(request: RecordedRequest): Reply =
        if (request.method == "POST" && request.path == "/api/mobile/recordings") {
            ApiServer.json("""{"id":"cap_rec","shareUrl":"https://cap.so/s/cap_rec"}""")
        } else {
            Reply(404)
        }

    private fun createdThenUnavailable(request: RecordedRequest): Reply =
        if (request.method == "POST" && request.path == "/api/mobile/recordings") {
            created(request)
        } else {
            Reply(503)
        }

    private suspend fun recorder(
        handler: (RecordedRequest) -> Reply,
        until: (RecordingUploadEvent) -> Boolean = { it is RecordingUploadEvent.Created },
        segments: List<RecordedSegment> = emptyList(),
        body: suspend (RecordingUploads, CapApi, RecordingJob) -> Unit,
    ) {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        ApiServer(handler).use { server ->
            val api =
                CapApi(server.environment, "Cap-Android/test", credentials = { Samples.richie })
            val uploads =
                RecordingUploads(
                    root = folder.root,
                    api = api,
                    engine = UploadEngine(server.environment),
                    currentUserId = { Samples.richie.userId },
                    scope = scope,
                )
            val created = scope.async { uploads.events.first(until) }
            val job =
                RecordingJob(
                    userId = Samples.richie.userId,
                    title = "Screen Recording",
                    format = RecordingJob.Format(886, 1920, 30),
                    organizationId = null,
                    folderId = null,
                    hasAudio = true,
                    segments = segments,
                )
            uploads.begin(job)
            created.await()
            body(uploads, api, job)
        }
        scope.cancel()
    }
}
