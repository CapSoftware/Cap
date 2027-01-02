package so.cap.mobile.app

import java.io.File
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.flow.transformWhile
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CredentialSnapshot
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingCut
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.kit.SnapshotCache
import so.cap.kit.UploadEngine
import so.cap.mobile.app.ApiServer.Companion.json

class RecordingCoordinatorTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val uploadScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val deleted = CompletableDeferred<String>()
    private val copied = CompletableDeferred<String>()
    private var onCopy: (String) -> Unit = {}
    private var server: ApiServer? = null

    @After
    fun stop() {
        uploadScope.cancel()
        server?.close()
    }

    private var origin = ""

    private fun targets(body: String): String =
        Regex("segments/[a-z]+/[a-z_0-9.]+").findAll(body).joinToString(",") {
            """"${it.value}":{"type":"put","url":"$origin/storage/${it.value}","headers":{}}"""
        }

    private fun coordinator(
        refusesRecordings: Boolean = false,
        sequentialCaps: Boolean = false,
        running: Boolean = true,
        saveVideo: suspend (String, List<List<File>>) -> Boolean = { _, _ -> false },
        completion: () -> Reply = { json("{}", status = 403) },
    ): RecordingCoordinator {
        val created = java.util.concurrent.atomic.AtomicInteger(0)
        val started = ApiServer { request ->
            when {
                request.method == "POST" && request.path == "/api/mobile/recordings" ->
                    if (refusesRecordings) Reply(404)
                    else {
                        val suffix = if (sequentialCaps) "_${created.incrementAndGet()}" else ""
                        json(
                            """{"id":"cap_rec$suffix","shareUrl":"https://cap.so/s/cap_rec$suffix"}"""
                        )
                    }
                request.path.endsWith("/segments/targets") ->
                    json("""{"uploads":{${targets(request.body)}}}""")
                request.method == "PUT" -> Reply(200)
                request.path.endsWith("/complete") -> completion()
                request.method == "DELETE" -> {
                    deleted.complete(request.path)
                    json("{}")
                }
                else -> json("{}", status = 503)
            }
        }
        server = started
        origin = started.environment.baseUrl.trimEnd('/')
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        val recordings =
            RecordingUploads(
                root = folder.newFolder("recordings"),
                api = api,
                engine = UploadEngine(started.environment),
                currentUserId = { Samples.richie.userId },
                scope = uploadScope,
            )
        val coordinator =
            RecordingCoordinator(
                recordings,
                api,
                clock.scope,
                clipboard = {
                    onCopy(it)
                    copied.complete(it)
                },
                startUploads = {},
                saveVideo = saveVideo,
            )
        coordinator.session =
            SessionModel(api, SnapshotCache(folder.newFolder("cache")), Samples.richie, clock.scope)
        if (running) coordinator.start()
        return coordinator
    }

    private fun job() =
        RecordingJob(
            userId = Samples.richie.userId,
            title = "Cap Recording",
            format = RecordingJob.Format(1080, 1920, 30),
            organizationId = null,
            folderId = null,
            hasAudio = true,
        )

    @Test
    fun theNewestRecordingsLinkIsCopiedAsSoonAsItsCapExists() {
        val coordinator = coordinator()
        coordinator.isRecorderVisible = true
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)

        assertEquals("https://cap.so/s/cap_rec", runBlocking { copied.await() })
        val item = coordinator.recent.single()
        assertEquals("cap_rec", item.capId)
        assertTrue(item.linkCopied)
        assertEquals(RecentStatus.Uploading(0.0), item.status)
    }

    @Test
    fun aRecordingCutShortIsShownOnceItsOwnerIsBack() {
        val coordinator =
            coordinator(running = false, completion = { json("""{"success":true}""") })
        val session = coordinator.session
        coordinator.session = null
        val job = job()
        coordinator.recordings.begin(job)
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        runBlocking {
            coordinator.recordings.resumeAll()
            coordinator.recordings.awaitNoUnfinishedJobs()
        }
        coordinator.start()
        assertNull(coordinator.afterItem())

        coordinator.session = session
        val item = checkNotNull(coordinator.afterItem())
        assertEquals(RecordingCut.CAP_CLOSED, item.cut)
        assertEquals("cap_rec", item.capId)
        assertEquals(RecentStatus.Ready, item.status)
        assertFalse(copied.isCompleted)
    }

    @Test
    fun closingAfterDoesNotDeleteAFailedRecordingOrItsCap() {
        val coordinator = coordinator()
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)
        runBlocking { copied.await() }
        coordinator.recordings.add(RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8), job.id)
        awaitPhase(coordinator, LivePhase.Failed)

        coordinator.dismissAfter()

        assertNull(coordinator.afterItem())
        assertEquals(RecordingJob.Phase.FAILED, coordinator.recordings.job(job.id)?.phase)
        assertTrue(File(coordinator.recordings.root, "${job.id}/job.json").isFile)
        assertFalse(deleted.isCompleted)
    }

    @Test
    fun aRecordingThatFailsToUploadShowsWhyAndDeletesItsCap() {
        val coordinator = coordinator()
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)
        runBlocking { copied.await() }
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0)
        awaitPhase(coordinator, LivePhase.Failed)

        val message =
            "Recordings on the free plan can be up to 5 minutes. Upgrade to Cap Pro for longer ones."
        assertEquals(RecentStatus.Failed(message), coordinator.recent.single().status)
        runBlocking {
            withTimeout(10_000) {
                checkNotNull(coordinator.session).toasts.current.first { it?.message == message }
            }
        }

        coordinator.dismissAfter()
        assertEquals(job.id, coordinator.failedRecordings.single().jobId)
        assertFalse(deleted.isCompleted)
        coordinator.discardFailed(job.id)

        assertEquals("/api/mobile/caps/cap_rec", runBlocking { deleted.await() })
    }

    @Test
    fun aRecordingWhoseCapIsRefusedGoesOnAndAsksWhatToDoOnceItHasEnded() {
        val coordinator = coordinator(refusesRecordings = true)
        val job = job()
        val recordings = coordinator.recordings
        RecordingUploads.markActive(job.id, true)
        try {
            recordings.begin(job)
            runBlocking { withTimeout(10_000) { recordings.transfer(job.id).first { it.refused } } }
            for (segment in
                listOf(
                    RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                    RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
                )) {
                File(recordings.directory(job.id), segment.fileName).writeBytes(ByteArray(8))
                recordings.add(segment, job.id)
            }
            assertNull(checkNotNull(coordinator.session).toasts.current.value)
            assertTrue(coordinator.failedRecordings.isEmpty())
            recordings.finish(job.id, 2.0)
        } finally {
            RecordingUploads.markActive(job.id, false)
        }

        coordinator.screenRecordingStopped(job.id)

        val item = checkNotNull(coordinator.afterItem())
        assertEquals(
            RecentStatus.Failed("Cap couldn't take the upload. The recording is still here."),
            item.status,
        )
        assertEquals(2.0, checkNotNull(item.durationSeconds), 0.0)
        assertTrue(item.rescue.save)
        assertEquals(job.id, coordinator.failedRecordings.single().jobId)
        awaitPhase(coordinator, LivePhase.Failed)
    }

    @Test
    fun aStoppedRecordingsUploadIsFedToTheUploadNotification() {
        val heldCompletion = HeldReply(json("{}", status = 403))
        val coordinator = coordinator(completion = { heldCompletion.answer() })
        val job = job()
        coordinator.recordings.begin(job)
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0)
        coordinator.cameraRecordingStopped(job.id)
        runBlocking { copied.await() }
        heldCompletion.release.complete(Unit)

        val updates = runBlocking {
            coordinator
                .updates()
                .transformWhile {
                    emit(it)
                    it.state?.isActive == true
                }
                .toList()
        }

        assertTrue(updates.all { it.jobId == job.id && it.title == "Cap Recording" })
        assertEquals(setOf("cap_rec"), updates.mapNotNull { it.capId }.toSet())
        assertEquals(LivePhase.Uploading, updates.first().state?.phase)
        val message =
            "Recordings on the free plan can be up to 5 minutes. Upgrade to Cap Pro for longer ones."
        assertEquals(LivePhase.Failed, updates.last().state?.phase)
        assertEquals(message, updates.last().state?.message)
        assertEquals("cap_rec", updates.last().state?.capId)

        coordinator.discardFailed(job.id)

        assertEquals("/api/mobile/caps/cap_rec", runBlocking { deleted.await() })
        val cleared = runBlocking { coordinator.updates().first { it.state == null } }
        assertEquals("cap_rec", cleared.capId)
        assertNull(coordinator.afterItem())
        assertTrue(coordinator.failedRecordings.isEmpty())
    }

    @Test
    fun cancellingAnUploadingRecordingClearsItsRowPageAndNotification() {
        val coordinator = coordinator()
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)
        runBlocking { copied.await() }

        coordinator.recordings.discard(job.id)

        val ended = runBlocking {
            withTimeout(10_000) { coordinator.updates().first { it.state == null } }
        }
        assertEquals("cap_rec", ended.capId)
        assertTrue(coordinator.recent.isEmpty())
        assertEquals(null, coordinator.afterItem())
    }

    @Test
    fun aFailureBeforeTheCoordinatorStartsIsStillShownAndCleanedUp() {
        val coordinator = coordinator(running = false)
        val job = job()
        coordinator.recordings.begin(job)
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0)
        runBlocking { withTimeout(10_000) { coordinator.recordings.awaitNoUnfinishedJobs() } }

        coordinator.start()

        awaitPhase(coordinator, LivePhase.Failed)
        val message =
            "Recordings on the free plan can be up to 5 minutes. Upgrade to Cap Pro for longer ones."
        runBlocking {
            withTimeout(10_000) {
                checkNotNull(coordinator.session).toasts.current.first { it?.message == message }
            }
        }
        assertFalse(deleted.isCompleted)
        assertNull(coordinator.afterItem())
        coordinator.openAfter(job.id)
        assertEquals(RecentStatus.Failed(message), coordinator.afterItem()?.status)
        coordinator.discardFailed(job.id)
        assertEquals("/api/mobile/caps/cap_rec", runBlocking { deleted.await() })
    }

    @Test
    fun anotherAccountStartsWithAnEmptyList() {
        val coordinator = coordinator()
        coordinator.cameraRecordingStopped(UUID.randomUUID().toString())
        assertEquals(1, coordinator.recent.size)
        val api =
            CapApi(
                checkNotNull(server).environment,
                "Cap-Android/test",
                credentials = { Samples.richie },
            )
        val other = CredentialSnapshot("6c1d2e3f-4a5b-4c6d-8e7f-9a0b1c2d3e4f", "user_other")

        coordinator.session =
            SessionModel(api, SnapshotCache(folder.newFolder("other")), other, clock.scope)

        assertTrue(coordinator.recent.isEmpty())
    }

    @Test
    fun aStoppedScreenRecordingIsListedAsOneAndItsLinkCopied() {
        val coordinator = coordinator()
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.screenRecordingStopped(job.id)

        assertEquals("https://cap.so/s/cap_rec", runBlocking { copied.await() })
        val item = coordinator.recent.single()
        assertTrue(item.screen)
        assertTrue(item.linkCopied)
    }

    @Test
    fun aScreenRecordingWhoseUploadFinishesBeforeItIsListedShowsAsReady() {
        val coordinator = coordinator(completion = { json("""{"success":true}""") })
        val job = job()
        coordinator.recordings.begin(job)
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0)
        runBlocking { coordinator.updates().first { it.state?.phase == LivePhase.Done } }

        coordinator.screenRecordingStopped(job.id)

        assertEquals(RecentStatus.Ready, coordinator.recent.single().status)
    }

    @Test
    fun aRecordingListedBeforeItsFinishedUploadIsHeardOfStillSaysWhyItEnded() {
        val coordinator =
            coordinator(running = false, completion = { json("""{"success":true}""") })
        val job = job()
        coordinator.recordings.begin(job)
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0, RecordingCut.NO_SPACE)
        runBlocking { withTimeout(10_000) { coordinator.recordings.awaitNoUnfinishedJobs() } }
        coordinator.screenRecordingStopped(job.id)

        coordinator.start()

        awaitPhase(coordinator, LivePhase.Done)
        val item = checkNotNull(coordinator.afterItem())
        assertEquals(RecentStatus.Ready, item.status)
        assertEquals(RecordingCut.NO_SPACE, item.cut)
        assertEquals(2.0, checkNotNull(item.durationSeconds), 0.0)
        assertEquals("Cap Recording", item.title)
    }

    @Test
    fun aLinkIsMarkedAsCopiedBeforeItReachesTheClipboard() {
        val coordinator = coordinator()
        val marked = CompletableDeferred<Boolean>()
        onCopy = { marked.complete(coordinator.recent.single().linkCopied) }
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.screenRecordingStopped(job.id)

        assertTrue(runBlocking { marked.await() })
    }

    @Test
    fun aScreenRecordingThatWasTooShortSaysSo() {
        val coordinator = coordinator()
        coordinator.screenRecordingTooShort()

        assertEquals(
            "Recording was too short",
            coordinator.session?.toasts?.current?.value?.message,
        )
        assertTrue(coordinator.recent.isEmpty())
    }

    @Test
    fun theListKeepsTheSixNewestRecordings() {
        val coordinator = coordinator()
        val ids = List(7) { UUID.randomUUID().toString() }
        ids.forEach(coordinator::cameraRecordingStopped)

        assertEquals(ids.reversed().take(6), coordinator.recent.map { it.jobId })
    }

    @Test
    fun stoppingARecordingOpensTheAfterScreenWithItsDuration() {
        val coordinator = coordinator()
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)

        val item = coordinator.afterItem()
        assertEquals(job.id, item?.jobId)
        assertEquals(RecentStatus.Uploading(0.0), item?.status)
    }

    @Test
    fun aFailureShownOnTheAfterScreenKeepsTheRecordingForRetry() {
        val attempts = java.util.concurrent.atomic.AtomicInteger(0)
        val coordinator =
            coordinator(
                completion = {
                    if (attempts.incrementAndGet() == 1) json("{}", status = 403)
                    else json("""{"success":true}""")
                }
            )
        coordinator.isRecorderVisible = true
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)
        runBlocking { copied.await() }
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0)

        awaitPhase(coordinator, LivePhase.Failed)
        assertTrue(coordinator.recent.single().status is RecentStatus.Failed)
        assertTrue(coordinator.recordings.job(job.id) != null)

        coordinator.retryAfter()

        assertEquals(RecentStatus.Uploading(0.0), coordinator.recent.single().status)
        awaitPhase(coordinator, LivePhase.Done)
        assertEquals(RecentStatus.Ready, coordinator.recent.single().status)
    }

    private fun RecordingCoordinator.record(job: RecordingJob) {
        recordings.begin(job)
        cameraRecordingStopped(job.id)
        for (index in 0..1) {
            val segment = RecordedSegment(RecordingTrack.VIDEO, index, index * 2.0, 8)
            File(recordings.directory(job.id), segment.fileName).writeBytes(ByteArray(8))
            recordings.add(segment, job.id)
        }
        recordings.finish(job.id, 2.0)
    }

    @Test
    fun aRecordingWhoseCapIsGoneCanBeSavedAndUploadedAsANewCap() {
        val saves = mutableListOf<Pair<String, List<String>>>()
        val finished = CompletableDeferred<Boolean>()
        val completions = java.util.concurrent.atomic.AtomicInteger()
        val coordinator =
            coordinator(
                sequentialCaps = true,
                saveVideo = { title, tracks ->
                    saves += title to tracks.flatten().map { it.name }
                    finished.await()
                },
                completion = {
                    if (completions.getAndIncrement() == 0) Reply(404)
                    else json("""{"success":true}""")
                },
            )
        val job = job()
        coordinator.record(job)
        val notice = awaitPhase(coordinator, LivePhase.Failed)
        assertFalse("its notice doesn't offer what can't work", notice.canRetry)
        val rescue = checkNotNull(coordinator.afterItem()).rescue
        assertEquals(RecordingRescue(retry = false, startOver = true, save = true), rescue)

        coordinator.saveAfter()
        coordinator.saveAfter()
        val saving = RecordingRescue.Saving.RUNNING
        assertEquals(saving, coordinator.afterItem()?.rescue?.saving)
        finished.complete(true)
        assertEquals(RecordingRescue.Saving.DONE, coordinator.afterItem()?.rescue?.saving)
        assertEquals(listOf(job.title to listOf("video_init.mp4", "video_000001.m4s")), saves)

        coordinator.uploadAfterAsNewCap()
        awaitPhase(coordinator, LivePhase.Uploading)
        assertTrue(coordinator.failedRecordings.isEmpty())
        awaitPhase(coordinator, LivePhase.Done)
        val ready = checkNotNull(coordinator.afterItem())
        assertEquals(RecentStatus.Ready, ready.status)
        assertEquals("cap_rec_2", ready.capId)
        assertEquals("https://cap.so/s/cap_rec_2", ready.shareUrl)
    }

    @Test
    fun aRecordingOverThePlansLimitCanBeSavedOrTriedAgain() {
        val coordinator = coordinator()
        coordinator.record(job())
        assertTrue(awaitPhase(coordinator, LivePhase.Failed).canRetry)
        assertEquals(
            RecordingRescue(retry = true, startOver = false, save = true, limited = true),
            coordinator.afterItem()?.rescue,
        )
    }

    @Test
    fun aFailureAfterClosingCanBeReopenedAndRetriedWithoutAnotherCap() {
        val held = HeldReply(json("{}", status = 403))
        val attempts = java.util.concurrent.atomic.AtomicInteger()
        val coordinator =
            coordinator(
                completion = {
                    if (attempts.getAndIncrement() == 0) held.answer()
                    else json("""{"success":true}""")
                }
            )
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)
        for (index in 0..1) {
            val segment = RecordedSegment(RecordingTrack.VIDEO, index, index * 2.0, 8)
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0)
        runBlocking { held.arrived.await() }
        coordinator.dismissAfter()
        held.release.complete(Unit)
        awaitPhase(coordinator, LivePhase.Failed)

        assertNull(coordinator.afterItem())
        val failed = coordinator.failedRecordings.single()
        assertEquals(job.id, failed.jobId)
        assertEquals(job.createdAt, failed.createdAt)
        assertEquals(job.title, failed.title)
        assertEquals(2.0, failed.durationSeconds)
        repeat(RecordingCoordinator.KEPT) {
            coordinator.cameraRecordingStopped(UUID.randomUUID().toString())
        }
        coordinator.openAfter(job.id)
        coordinator.retryAfter()
        coordinator.retryAfter()
        coordinator.discardFailed(job.id)
        awaitPhase(coordinator, LivePhase.Done)

        assertEquals(RecentStatus.Ready, coordinator.afterItem()?.status)
        assertEquals(1, checkNotNull(server).count("POST", "/api/mobile/recordings"))
        assertEquals(2, checkNotNull(server).requests.count { it.method == "PUT" })
        assertEquals(2, attempts.get())
        assertFalse(deleted.isCompleted)
        assertTrue(coordinator.failedRecordings.isEmpty())
    }

    @Test
    fun aFailureRetriedOutsideTheRecorderIsNoLongerAFailure() {
        val held = HeldReply(json("""{"success":true}"""))
        val attempts = java.util.concurrent.atomic.AtomicInteger()
        val coordinator =
            coordinator(
                completion = {
                    if (attempts.getAndIncrement() == 0) json("{}", status = 403) else held.answer()
                }
            )
        val job = job()
        coordinator.record(job)
        awaitPhase(coordinator, LivePhase.Failed)
        coordinator.dismissAfter()
        assertEquals(job.id, coordinator.failedRecordings.single().jobId)

        assertTrue(coordinator.recordings.retry(job.id))
        awaitPhase(coordinator, LivePhase.Uploading)
        assertTrue(coordinator.failedRecordings.isEmpty())
        assertTrue(coordinator.recent.single().status is RecentStatus.Uploading)

        held.release.complete(Unit)
        awaitPhase(coordinator, LivePhase.Done)
        assertTrue(coordinator.failedRecordings.isEmpty())
        assertEquals(RecentStatus.Ready, coordinator.recent.single().status)
    }

    @Test
    fun whatIsNotSentYetIsToldNewestFirstAndCanBeOpened() {
        val coordinator = coordinator(running = false)
        val older = job().copy(phase = RecordingJob.Phase.UPLOADING, durationSeconds = 4.0)
        val newer =
            older.copy(
                id = UUID.randomUUID().toString(),
                createdAt = older.createdAt.plusSeconds(60),
            )
        val others =
            listOf(
                job(),
                older.copy(id = UUID.randomUUID().toString(), userId = "another"),
                older.copy(
                    id = UUID.randomUUID().toString(),
                    phase = RecordingJob.Phase.FAILED,
                    failure = "Not uploaded",
                ),
            )
        (others + older + newer).forEach(coordinator.recordings::begin)

        assertEquals(listOf(newer.id, older.id), coordinator.waitingRecordings().map { it.jobId })
        coordinator.openAfter(older.id)
        val opened = checkNotNull(coordinator.afterItem())
        assertEquals(RecentStatus.Uploading(0.0), opened.status)
        assertEquals(4.0, opened.durationSeconds)
    }

    @Test
    fun aRelaunchRestoresOnlyTheSignedInUsersFailuresEvenWithoutACapId() {
        val first = coordinator()
        val session = checkNotNull(first.session)
        val failed = job().copy(phase = RecordingJob.Phase.FAILED, failure = "Not uploaded")
        val other = failed.copy(id = UUID.randomUUID().toString(), userId = "another")
        first.recordings.begin(failed)
        first.recordings.begin(other)
        val restored =
            RecordingCoordinator(
                RecordingUploads(
                    first.recordings.root,
                    session.api,
                    UploadEngine(session.api.environment),
                    currentUserId = { session.credentials.userId },
                    scope = uploadScope,
                ),
                session.api,
                clock.scope,
                clipboard = {},
                startUploads = {},
                saveVideo = { _, _ -> false },
            )
        restored.start()
        assertTrue(restored.failedRecordings.isEmpty())
        restored.session = session
        assertEquals(failed.id, restored.failedRecordings.single().jobId)
        restored.openAfter(other.id)
        restored.discardFailed(other.id)
        assertNull(restored.afterItem())
        assertTrue(restored.recordings.job(other.id) != null)
        restored.openAfter(failed.id)
        assertEquals(RecentStatus.Failed("Not uploaded"), restored.afterItem()?.status)
        restored.dismissAfter()
        restored.discardFailed(failed.id)
        assertTrue(restored.failedRecordings.isEmpty())
        assertFalse(File(first.recordings.root, failed.id).exists())
        assertTrue(checkNotNull(server).requests.isEmpty())
    }

    @Test
    fun dismissingAFailedRowDiscardsItsRecording() {
        val coordinator = coordinator()
        val job = job()
        coordinator.recordings.begin(job)
        coordinator.cameraRecordingStopped(job.id)
        runBlocking { copied.await() }
        for (segment in
            listOf(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
            )) {
            File(coordinator.recordings.directory(job.id), segment.fileName)
                .writeBytes(ByteArray(8))
            coordinator.recordings.add(segment, job.id)
        }
        coordinator.recordings.finish(job.id, 2.0)
        awaitPhase(coordinator, LivePhase.Failed)

        coordinator.dismissAfter()
        coordinator.dismiss(coordinator.recent.single())

        assertTrue(coordinator.recent.isEmpty())
        coordinator.discardFailed(job.id)
        assertNull(coordinator.recordings.job(job.id))
        assertEquals("/api/mobile/caps/cap_rec", runBlocking { deleted.await() })
    }

    @Test
    fun earlyCompletionsAreBoundedToTheVisibleList() {
        val coordinator =
            coordinator(sequentialCaps = true, completion = { json("""{"success":true}""") })
        val jobs = List(RecordingCoordinator.KEPT + 1) { job() }
        for (job in jobs) {
            coordinator.recordings.begin(job)
            for (segment in
                listOf(
                    RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                    RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 8),
                )) {
                File(coordinator.recordings.directory(job.id), segment.fileName)
                    .writeBytes(ByteArray(8))
                coordinator.recordings.add(segment, job.id)
            }
            coordinator.recordings.finish(job.id, 2.0)
        }
        val done = runBlocking {
            withTimeout(10_000) {
                coordinator
                    .updates()
                    .filter { it.state?.phase == LivePhase.Done }
                    .take(jobs.size)
                    .toList()
            }
        }
        assertEquals(jobs.size, done.map { it.capId }.distinct().size)

        val statuses = jobs.map {
            coordinator.cameraRecordingStopped(it.id)
            coordinator.recent.first { row -> row.jobId == it.id }.status
        }

        assertEquals(RecordingCoordinator.KEPT, statuses.count { it == RecentStatus.Ready })
        assertEquals(1, statuses.count { it is RecentStatus.Uploading })
    }

    private fun awaitPhase(
        coordinator: RecordingCoordinator,
        phase: LivePhase,
    ): RecordingUploadUpdate = runBlocking {
        withTimeout(10_000) { coordinator.updates().first { it.state?.phase == phase } }
    }
}
