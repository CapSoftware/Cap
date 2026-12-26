package so.cap.kit

import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Duration
import java.time.Instant
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.pow
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException

sealed interface RecordingUploadEvent {
    data class Created(val jobId: String, val capId: String, val shareUrl: String) :
        RecordingUploadEvent

    data class Progress(val jobId: String, val uploaded: Long, val total: Long) :
        RecordingUploadEvent

    data class Completed(val job: RecordingJob) : RecordingUploadEvent

    /** Cap stopped while this was being recorded, and kept what had reached the phone. */
    data class Recovered(val job: RecordingJob) : RecordingUploadEvent

    data class Failed(val job: RecordingJob, val message: String) : RecordingUploadEvent

    /** A failed recording is being sent again. */
    data class Retried(val job: RecordingJob) : RecordingUploadEvent

    data class Discarded(val job: RecordingJob) : RecordingUploadEvent {
        val jobId: String
            get() = job.id
    }
}

data class UnsentRecording(val job: RecordingJob, val waitingForNetwork: Boolean)

class RecordingUploads(
    val root: File,
    private val api: CapApi,
    private val engine: UploadEngine,
    private val currentUserId: () -> String?,
    private val scope: CoroutineScope,
    private val freeBytes: () -> Long = root::getUsableSpace,
    private val nanoTime: () -> Long = System::nanoTime,
    private val now: () -> Instant = Instant::now,
) {
    private class CachedTarget(val target: UploadTarget, val fetchedAt: Instant)

    private val lock = Any()
    private val persistLock = Any()
    private val saved = mutableMapOf<String, RecordingJob>()
    private val targets = mutableMapOf<String, MutableMap<String, CachedTarget>>()
    private val inFlight = mutableMapOf<String, MutableSet<String>>()
    private val transfers = mutableMapOf<String, CoroutineScope>()
    private val busy = mutableSetOf<String>()
    private val failures = mutableMapOf<String, Int>()
    private val retryScheduled = mutableMapOf<String, MutableSet<String>>()
    private val dirty = mutableSetOf<String>()
    private var persistScheduled = false
    private val uploadedFiles = mutableMapOf<String, MutableList<String>>()
    private val keptFiles = mutableMapOf<String, MutableList<String>>()
    private val speeds = mutableMapOf<String, TransferSpeed>()
    private val waiting = mutableSetOf<String>()
    private val sentAs = mutableMapOf<String, String>()
    private val shared =
        MutableSharedFlow<RecordingUploadEvent>(extraBufferCapacity = Int.MAX_VALUE)

    private val revision = MutableStateFlow(0L)
    private val transferRevision = MutableStateFlow(0L)

    private val queued = Channel<RecordingUploadEvent>(Channel.UNLIMITED)

    val events: Flow<RecordingUploadEvent> = shared

    val feed: Flow<RecordingUploadEvent> = queued.receiveAsFlow()

    private val pictures = File(root, PICTURES)
    private val choices = ConcurrentHashMap<String, PictureChoice>()

    init {
        root.mkdirs()
        saved += loadJobs()
        for (job in saved.values) {
            keptFiles[job.id] =
                job.segments
                    .filter { it.state == RecordedSegment.State.UPLOADED }
                    .mapTo(mutableListOf()) { it.fileName }
        }
        forgetPictures()
    }

    fun directory(jobId: String): File = File(root, jobId).apply { mkdirs() }

    /** A short playable clip from early in the recording. It outlives the uploaded segments. */
    fun picture(jobId: String): File? = File(pictures, "$jobId.mp4").takeIf { it.isFile }

    /**
     * The whole recording as a playlist over its own files, for as long as every part of it is
     * still on this phone.
     */
    fun film(jobId: String): File? {
        val job = job(jobId)?.takeIf { it.phase != RecordingJob.Phase.RECORDING } ?: return null
        val directory = File(root, jobId)
        val tracks =
            job.tracks
                .map { track -> track to job.segments.filter { it.track == track } }
                .filter { (_, parts) -> parts.any { !it.isInitialization } }
        val parts = tracks.flatMap { it.second }
        if (tracks.none { it.first == RecordingTrack.VIDEO }) return null
        if (parts.any { File(directory, it.fileName).length() != it.bytes }) return null
        return try {
            for ((track, segments) in tracks) {
                File(directory, "${track.rawValue}.m3u8")
                    .writeText(RecordingPlaylist.track(segments))
            }
            File(directory, "film.m3u8").also {
                it.writeText(RecordingPlaylist.film(job, tracks.map { track -> track.first }))
            }
        } catch (_: IOException) {
            null
        }
    }

    /** What has been recorded and is not all on the server, oldest first. */
    val unsent: Flow<List<UnsentRecording>> =
        combine(revision, transferRevision) { _, _ ->
                synchronized(lock) {
                    saved.values
                        .filter {
                            it.phase != RecordingJob.Phase.RECORDING &&
                                it.phase != RecordingJob.Phase.COMPLETED &&
                                it.durationSeconds != null
                        }
                        .sortedBy { it.createdAt }
                        .map { UnsentRecording(it, waitingForNetwork = it.id in waiting) }
                }
            }
            .distinctUntilChanged()

    fun begin(job: RecordingJob) {
        directory(job.id)
        synchronized(lock) { saved[job.id] = job }
        forgetPictures()
        persistNow(job.id)
        pump(job.id)
    }

    private val RecordingJob.isDrainingAfterFailure: Boolean
        get() = phase == RecordingJob.Phase.FAILED && durationSeconds == null && isActive(id)

    fun add(segment: RecordedSegment, jobId: String, showsCap: Boolean = false) {
        synchronized(lock) {
            val job = saved[jobId] ?: return
            if (
                job.phase != RecordingJob.Phase.RECORDING &&
                    job.phase != RecordingJob.Phase.UPLOADING &&
                    !job.isDrainingAfterFailure
            ) {
                return
            }
            val others = job.segments.filter { it.subpath != segment.subpath }
            saved[jobId] = job.copy(segments = others + segment)
        }
        keepPicture(segment, jobId, showsCap)
        transferChanged()
        persistNow(jobId)
        pump(jobId)
    }

    // Uploaded segments can be deleted while the recording still runs, so the clip the finished
    // recording takes its picture from has to be set aside as the segments arrive.
    private fun keepPicture(segment: RecordedSegment, jobId: String, showsCap: Boolean) {
        if (segment.track != RecordingTrack.VIDEO || segment.bytes > PICTURE_MAX_BYTES) return
        val recorded = File(File(root, jobId), segment.fileName)
        val header = File(pictures, "$jobId.init")
        val before =
            job(jobId)
                ?.segments
                ?.filter { it.track == RecordingTrack.VIDEO && it.index < segment.index }
                ?.sumOf { it.duration } ?: return
        try {
            if (segment.isInitialization) {
                pictures.mkdirs()
                recorded.copyTo(header, overwrite = true)
                return
            }
            val choice = choices.computeIfAbsent(jobId) { PictureChoice() }
            if (!choice.takes(before, showsCap)) return
            val next = File(pictures, "$jobId.next")
            next.outputStream().use { out ->
                header.inputStream().use { it.copyTo(out) }
                recorded.inputStream().use { it.copyTo(out) }
            }
            next.renameTo(File(pictures, "$jobId.mp4"))
        } catch (_: IOException) {}
    }

    private fun forgetPictures() {
        val kept = synchronized(lock) { saved.keys.toSet() }
        for (file in pictures.listFiles().orEmpty()) {
            if (file.nameWithoutExtension !in kept) file.delete()
        }
        choices.keys.retainAll(kept)
    }

    fun finish(jobId: String, durationSeconds: Double, cut: RecordingCut? = null) {
        synchronized(lock) {
            val job = saved[jobId] ?: return
            saved[jobId] =
                when {
                    job.isDrainingAfterFailure ->
                        job.copy(durationSeconds = durationSeconds, cut = cut)
                    job.phase == RecordingJob.Phase.RECORDING ->
                        job.copy(
                            phase = RecordingJob.Phase.UPLOADING,
                            durationSeconds = durationSeconds,
                            cut = cut,
                        )
                    else -> return
                }
        }
        transferChanged()
        persistNow(jobId)
        pump(jobId)
    }

    fun discard(jobId: String): String? = discard(jobId, failedFor = null)

    private fun discard(jobId: String, failedFor: String?): String? {
        val (job, transfer) =
            synchronized(lock) {
                if (failedFor != null && !canRecover(jobId, failedFor)) return null
                inFlight.remove(jobId)
                targets.remove(jobId)
                uploadedFiles.remove(jobId)
                keptFiles.remove(jobId)
                speeds.remove(jobId)
                waiting.remove(jobId)
                saved.remove(jobId) to transfers.remove(jobId)
            }
        transfer?.cancel()
        synchronized(persistLock) {
            File(root, jobId).deleteRecursively()
        }
        forgetPictures()
        if (job != null) send(RecordingUploadEvent.Discarded(job))
        return job?.capId
    }

    fun discardAll() {
        for (id in synchronized(lock) { saved.keys.toList() }) discard(id)
        forgetPictures()
    }

    suspend fun discardUnfinished() {
        for (job in jobs) {
            if (job.phase == RecordingJob.Phase.COMPLETED) continue
            val capId = discard(job.id)?.let(CapId::parse) ?: continue
            try {
                api.deleteCap(capId)
            } catch (_: CapApiException) {}
        }
    }

    private fun canRecover(jobId: String, owner: String): Boolean {
        val job = saved[jobId] ?: return false
        return job.userId == owner && job.phase == RecordingJob.Phase.FAILED && !isActive(jobId)
    }

    fun dismissFailed(jobId: String): String? {
        val owner = currentUserId() ?: return null
        return discard(jobId, failedFor = owner)
    }

    fun retry(jobId: String): Boolean =
        recover(jobId) { job ->
            job.copy(
                segments =
                    job.segments.map {
                        if (it.state == RecordedSegment.State.UPLOADED) it else it.afresh()
                    }
            )
        }

    /**
     * Uploads all of a failed recording again, as a new Cap. The one it had is left alone: it's
     * gone, or it isn't this person's any more.
     */
    fun startOver(jobId: String): Boolean {
        if (job(jobId)?.problem?.canStartOver != true || !isWhole(jobId)) return false
        return recover(jobId) { job ->
            // Refused before it had a Cap, it's the organisation that said no. Without one the
            // server picks the one the person is in now.
            val refused = job.capId == null && job.problem == RecordingProblem.REFUSED
            uploadedFiles.remove(jobId)
            keptFiles.remove(jobId)
            job.copy(
                capId = null,
                shareUrl = null,
                organizationId = job.organizationId.takeUnless { refused },
                folderId = job.folderId.takeUnless { refused },
                segments = job.segments.map { it.afresh() },
            )
        }
    }

    private fun RecordedSegment.afresh() = copy(state = RecordedSegment.State.PENDING, attempts = 0)

    /** Every piece of the recording is still on the phone. */
    fun isWhole(jobId: String): Boolean {
        val job = job(jobId) ?: return false
        return job.problem != RecordingProblem.INCOMPLETE &&
            job.segments.isNotEmpty() &&
            job.segments.all { isOnPhone(jobId, it) }
    }

    /**
     * The files of each track, in order, that play as one video when joined: all of the recording,
     * or as much of it from the start as is still on the phone. Empty when none of it can be
     * watched.
     */
    fun playable(jobId: String): List<List<File>> {
        val job = job(jobId) ?: return emptyList()
        val tracks =
            RecordingTrack.entries
                .map { track -> job.segments.filter { it.track == track }.sortedBy { it.index } }
                .filter { it.isNotEmpty() }
        val missing =
            tracks.minOfOrNull { segments ->
                segments
                    .withIndex()
                    .firstOrNull { (at, segment) ->
                        segment.index != at || !isOnPhone(jobId, segment)
                    }
                    ?.index ?: Int.MAX_VALUE
            } ?: 0
        val video = job.segments.count { it.track == RecordingTrack.VIDEO }
        if (minOf(missing, video) < 2) return emptyList()
        return tracks.map { track ->
            track.filter { it.index < missing }.map { File(File(root, jobId), it.fileName) }
        }
    }

    private fun isOnPhone(jobId: String, segment: RecordedSegment): Boolean =
        segment.bytes > 0 && File(File(root, jobId), segment.fileName).length() == segment.bytes

    private fun recover(jobId: String, change: (RecordingJob) -> RecordingJob): Boolean {
        val owner = currentUserId() ?: return false
        val (abandoned, again) =
            synchronized(lock) {
                if (!canRecover(jobId, owner)) return false
                val job = saved.getValue(jobId)
                failures[jobId] = 0
                inFlight.remove(jobId)
                speeds.remove(jobId)
                waiting.remove(jobId)
                targets.remove(jobId)
                val again =
                    change(job)
                        .copy(
                            phase = RecordingJob.Phase.UPLOADING,
                            durationSeconds = job.durationSeconds ?: job.recordedDuration,
                            failure = null,
                            problem = null,
                        )
                saved[jobId] = again
                transfers.remove(jobId) to again
            }
        abandoned?.cancel()
        persistNow(jobId)
        send(RecordingUploadEvent.Retried(again))
        scope.launch { pump(jobId) }
        return true
    }

    val jobs: List<RecordingJob>
        get() = synchronized(lock) { saved.values.sortedBy { it.createdAt } }

    fun job(id: String): RecordingJob? = synchronized(lock) { saved[id] }

    /** The recording that [capId] was made from, also once all of it has been sent. */
    fun recordingOf(capId: String): String? =
        synchronized(lock) {
            saved.values.firstOrNull { it.capId == capId }?.id ?: sentAs[capId]
        }

    fun transfer(jobId: String): Flow<RecordingTransfer> =
        transferRevision
            .map {
                synchronized(lock) {
                    val job = saved[jobId] ?: return@synchronized null
                    RecordingTransfer(
                        uploadedBytes = job.uploadedBytes,
                        recordedBytes = job.totalBytes,
                        bytesPerSecond = speeds[jobId]?.bytesPerSecond(),
                        waitingForNetwork = jobId in waiting,
                        refused = job.phase == RecordingJob.Phase.FAILED,
                    )
                }
            }
            .filterNotNull()
            .distinctUntilChanged()

    private fun transferChanged() = transferRevision.update { it + 1 }

    suspend fun awaitNoUnfinishedJobs() {
        if (jobs.all { it.isFinished }) return
        revision.first { jobs.all { it.isFinished } }
    }

    private fun send(event: RecordingUploadEvent) {
        shared.tryEmit(event)
        queued.trySend(event)
        revision.update { it + 1 }
    }

    /** Keeps what an interrupted recording has. It needs no network, so it can be seen at once. */
    fun recoverInterrupted() {
        val recovered =
            synchronized(lock) {
                saved.values
                    .filter { it.phase == RecordingJob.Phase.RECORDING && !isActive(it.id) }
                    .mapNotNull { job ->
                        job.recordedDuration?.let { duration ->
                            job.copy(
                                phase = RecordingJob.Phase.UPLOADING,
                                durationSeconds = duration,
                                cut = RecordingCut.CAP_CLOSED,
                            )
                        }
                    }
                    .onEach { saved[it.id] = it }
            }
        for (job in recovered) {
            persistNow(job.id)
            send(RecordingUploadEvent.Recovered(job))
        }
    }

    suspend fun resumeAll() {
        recoverInterrupted()
        val empty = mutableListOf<String>()
        val ids =
            synchronized(lock) {
                for ((id, loaded) in saved.toMap()) {
                    if (loaded.isFinished) continue
                    var job = loaded
                    if (job.phase == RecordingJob.Phase.RECORDING && !isActive(id)) {
                        empty += id
                        continue
                    }
                    if (job.phase == RecordingJob.Phase.COMPLETING && "$id|complete" !in busy) {
                        job = job.copy(phase = RecordingJob.Phase.UPLOADING)
                    }
                    val running = inFlight[id].orEmpty()
                    val segments =
                        job.segments.map {
                            if (
                                it.state == RecordedSegment.State.UPLOADING &&
                                    it.subpath !in running
                            ) {
                                it.copy(state = RecordedSegment.State.PENDING)
                            } else {
                                it
                            }
                        }
                    saved[id] = job.copy(segments = segments)
                    failures[id] = 0
                }
                saved.values.filter { !it.isFinished && it.id !in empty }.map { it.id }
            }
        for (id in empty) {
            val capId = discard(id)?.let(CapId::parse) ?: continue
            try {
                api.deleteCap(capId)
            } catch (_: CapApiException) {}
        }
        for (id in ids) {
            persistNow(id)
            pump(id)
        }
    }

    private fun pump(jobId: String) {
        val job = job(jobId)?.takeUnless { it.isFinished } ?: return
        val userId = currentUserId() ?: return
        if (userId != job.userId) {
            discard(jobId)
            return
        }
        val capId = job.capId?.let(CapId::parse)
        if (capId == null) {
            create(job)
            return
        }
        fetchTargets(jobId, capId)
        startUploads(jobId)
        completeIfReady(jobId, capId)
    }

    private fun claim(jobId: String, work: String): Boolean =
        synchronized(lock) { busy.add("$jobId|$work") }

    private fun release(jobId: String, work: String) {
        synchronized(lock) { busy.remove("$jobId|$work") }
    }

    private fun create(job: RecordingJob) {
        val claimed =
            synchronized(lock) {
                saved[job.id]?.capId == null && busy.add("${job.id}|create")
            }
        if (!claimed) return
        scope.launch {
            try {
                val created =
                    api.createRecording(
                        fileName = job.title + ".mp4",
                        width = job.format.width,
                        height = job.format.height,
                        fps = job.format.fps,
                        organizationId = job.organizationId,
                        folderId = job.folderId,
                    )
                val capId =
                    CapId.parse(created.id) ?: throw CapApiException(CapApiError.InvalidResponse)
                val stored =
                    synchronized(lock) {
                        val current = saved[job.id]
                        if (current != null) {
                            saved[job.id] =
                                current.copy(capId = capId.rawValue, shareUrl = created.shareUrl)
                            failures[job.id] = 0
                            waiting.remove(job.id)
                        }
                        current != null
                    }
                transferChanged()
                release(job.id, "create")
                if (!stored) {
                    try {
                        api.deleteCap(capId)
                    } catch (_: CapApiException) {}
                    return@launch
                }
                persistNow(job.id)
                send(RecordingUploadEvent.Created(job.id, capId.rawValue, created.shareUrl))
                pump(job.id)
            } catch (exception: CapApiException) {
                release(job.id, "create")
                if (exception.error == CapApiError.NotFound && job.folderId != null) {
                    // The folder is gone. The library is a better place than nowhere.
                    update(job.id) { it.copy(folderId = null) }
                    pump(job.id)
                    return@launch
                }
                handle(exception.error, job.id)
            }
        }
    }

    private fun isFresh(target: CachedTarget, at: Instant): Boolean =
        Duration.between(target.fetchedAt, at) < TARGET_LIFETIME

    private fun fetchTargets(jobId: String, capId: CapId) {
        if (!claim(jobId, "targets")) return
        val at = now()
        val wanted =
            synchronized(lock) {
                    val known = targets[jobId].orEmpty().filterValues { isFresh(it, at) }.keys
                    saved[jobId]?.let { RecordingTargetPlanner.subpathsToRequest(it, known) }
                }
                .orEmpty()
        if (wanted.isEmpty()) {
            release(jobId, "targets")
            return
        }
        scope.launch {
            try {
                val fetched = api.recordingUploadTargets(capId, wanted)
                val fetchedAt = now()
                synchronized(lock) {
                    if (jobId in saved) {
                        val cached = targets.getOrPut(jobId) { mutableMapOf() }
                        for ((subpath, target) in fetched) {
                            cached[subpath] = CachedTarget(target, fetchedAt)
                        }
                    }
                }
                release(jobId, "targets")
                if (wanted.all { it in fetched }) {
                    synchronized(lock) {
                        failures[jobId] = 0
                        waiting.remove(jobId)
                    }
                    transferChanged()
                    pump(jobId)
                } else {
                    scheduleRetry(jobId)
                }
            } catch (exception: CapApiException) {
                release(jobId, "targets")
                handle(exception.error, jobId)
            }
        }
    }

    private fun startUploads(jobId: String) {
        val directory = File(root, jobId)
        val at = now()
        val (picked, transfer, capId) =
            synchronized(lock) {
                val job = saved[jobId]?.takeUnless { it.isFinished } ?: return
                val running = inFlight.getOrPut(jobId) { mutableSetOf() }
                val cached = targets[jobId].orEmpty()
                val delayed = retryScheduled[jobId].orEmpty()
                val segments = job.segments.toMutableList()
                val picked = mutableListOf<Pair<RecordedSegment, UploadTarget>>()
                val pending =
                    segments.indices
                        .filter { segments[it].state == RecordedSegment.State.PENDING }
                        .sortedBy { segments[it].index }
                for (index in pending) {
                    if (running.size >= MAX_CONCURRENT_UPLOADS) break
                    val segment = segments[index]
                    if (segment.subpath in delayed) continue
                    val target = cached[segment.subpath]?.takeIf { isFresh(it, at) }
                    if (target == null || segment.subpath in running) continue
                    segments[index] = segment.copy(state = RecordedSegment.State.UPLOADING)
                    running += segment.subpath
                    picked += segments[index] to target.target
                }
                saved[jobId] = job.copy(segments = segments)
                if (picked.isEmpty()) return
                val transfer =
                    transfers.getOrPut(jobId) {
                        val parent = SupervisorJob(scope.coroutineContext[Job])
                        CoroutineScope(scope.coroutineContext + parent)
                    }
                Triple(picked, transfer, job.capId)
            }
        for ((segment, target) in picked) {
            val file = File(directory, segment.fileName)
            if (segment.bytes <= 0 || file.length() != segment.bytes) {
                fail(jobId, RecordingProblem.INCOMPLETE, RecordingError.MissingSegments)
                return
            }
            val prepared =
                try {
                    engine.prepareRequest(
                        file = file,
                        fileName = segment.fileName,
                        contentType = "video/mp4",
                        size = segment.bytes,
                        target = target,
                        workDirectory = directory,
                    )
                } catch (exception: UploadException) {
                    if (exception.error == UploadError.FileUnavailable) {
                        fail(jobId, RecordingProblem.INCOMPLETE, RecordingError.MissingSegments)
                        return
                    }
                    segmentFinished(jobId, capId, segment.subpath, exception.error)
                    continue
                }
            transfer.launch {
                synchronized(lock) {
                    speeds.getOrPut(jobId, ::TransferSpeed).started(nanoTime())
                }
                val failure =
                    try {
                        engine.send(prepared)
                        null
                    } catch (exception: UploadException) {
                        exception.error
                    }
                synchronized(lock) {
                    val moved = if (failure == null) segment.bytes else 0
                    speeds[jobId]?.finished(moved, nanoTime())
                    if (failure is UploadError.Transport) waiting += jobId else waiting -= jobId
                }
                segmentFinished(jobId, capId, segment.subpath, failure)
            }
        }
    }

    private fun completeIfReady(jobId: String, capId: CapId) {
        val job = job(jobId)?.takeIf { it.isReadyToComplete } ?: return
        val completion =
            try {
                job.completion()
            } catch (exception: RecordingException) {
                fail(jobId, RecordingProblem.INCOMPLETE, exception.error)
                return
            }
        if (!claim(jobId, "complete")) return
        update(jobId) { it.copy(phase = RecordingJob.Phase.COMPLETING) }
        scope.launch {
            try {
                api.completeRecording(capId, completion)
                release(jobId, "complete")
                val (done, transfer) =
                    synchronized(lock) {
                        targets.remove(jobId)
                        inFlight.remove(jobId)
                        failures.remove(jobId)
                        uploadedFiles.remove(jobId)
                        keptFiles.remove(jobId)
                        speeds.remove(jobId)
                        waiting.remove(jobId)
                        sentAs[capId.rawValue] = jobId
                        saved.remove(jobId) to transfers.remove(jobId)
                    }
                transfer?.cancel()
                if (done == null) return@launch
                synchronized(persistLock) {
                    File(root, jobId).deleteRecursively()
                }
                send(
                    RecordingUploadEvent.Completed(done.copy(phase = RecordingJob.Phase.COMPLETED))
                )
            } catch (exception: CapApiException) {
                release(jobId, "complete")
                if (exception.error == CapApiError.Forbidden) {
                    fail(jobId, RecordingProblem.PLAN, RecordingError.TooLong)
                    return@launch
                }
                update(jobId) { it.copy(phase = RecordingJob.Phase.UPLOADING) }
                handle(exception.error, jobId)
            }
        }
    }

    private fun handle(error: CapApiError, jobId: String) {
        val problem = RecordingProblem.of(error, hasCap = job(jobId)?.capId != null)
        if (problem == null) {
            if (error is CapApiError.Transport || error == CapApiError.Offline) {
                synchronized(lock) { waiting += jobId }
                transferChanged()
            }
            scheduleRetry(jobId)
            return
        }
        val message =
            when {
                problem == RecordingProblem.CAP_GONE -> RecordingError.CapGone.description
                problem == RecordingProblem.PLAN -> RecordingError.NoSpace.description
                error == CapApiError.Forbidden -> RecordingError.NoAccess.description
                error == CapApiError.NotFound -> RecordingError.NotTaken.description
                else -> error.description
            }
        fail(jobId, problem, message)
    }

    private fun scheduleRetry(jobId: String, subpath: String? = null) {
        val wait =
            synchronized(lock) {
                val scheduled = jobId in retryScheduled
                val delayed = retryScheduled.getOrPut(jobId) { mutableSetOf() }
                if (subpath != null) delayed += subpath
                if (scheduled) return
                val count = (failures[jobId] ?: 0) + 1
                failures[jobId] = count
                retryDelay(count)
            }
        scope.launch {
            delay(wait)
            synchronized(lock) { retryScheduled -= jobId }
            pump(jobId)
        }
    }

    private fun fail(jobId: String, problem: RecordingProblem, error: RecordingError) =
        fail(jobId, problem, error.description)

    private fun fail(jobId: String, problem: RecordingProblem, message: String) {
        val failed =
            synchronized(lock) {
                val job = saved[jobId]?.takeUnless { it.isFinished } ?: return
                job.copy(
                        phase = RecordingJob.Phase.FAILED,
                        failure = message,
                        problem = problem,
                    )
                    .also { saved[jobId] = it }
            }
        persistNow(jobId)
        transferChanged()
        send(RecordingUploadEvent.Failed(failed, message))
    }

    private fun update(jobId: String, change: (RecordingJob) -> RecordingJob) {
        synchronized(lock) { saved[jobId] = change(saved[jobId] ?: return) }
        persistNow(jobId)
    }

    private fun segmentFinished(
        jobId: String,
        capId: String?,
        subpath: String,
        failure: UploadError?,
    ) {
        val full = failure?.let(RecordingProblem::of)
        val (progress, giveUp) =
            synchronized(lock) {
                val job = saved[jobId]?.takeIf { it.capId == capId } ?: return
                inFlight[jobId]?.remove(subpath)
                val index = job.segments.indexOfFirst { it.subpath == subpath }
                if (index < 0) return
                val segment = job.segments[index]
                val refused = failure != null && failure !is UploadError.Transport
                val finished =
                    when {
                        failure == null -> segment.copy(state = RecordedSegment.State.UPLOADED)
                        refused ->
                            segment.copy(
                                state = RecordedSegment.State.PENDING,
                                attempts = segment.attempts + 1,
                            )
                        else -> segment.copy(state = RecordedSegment.State.PENDING)
                    }
                if (failure == null) {
                    uploadedFiles.getOrPut(jobId) { mutableListOf() } += segment.fileName
                } else if (failure is UploadError.Rejected && failure.status in 400..499) {
                    targets[jobId]?.remove(subpath)
                }
                val segments = job.segments.toMutableList().also { it[index] = finished }
                val next = job.copy(segments = segments)
                saved[jobId] = next
                val exhausted = refused && finished.attempts >= MAX_SEGMENT_ATTEMPTS
                if (failure != null && full == null && !exhausted) scheduleRetry(jobId, subpath)
                val progress =
                    RecordingUploadEvent.Progress(jobId, next.uploadedBytes, next.totalBytes)
                progress to exhausted
            }
        send(progress)
        transferChanged()
        schedulePersist(jobId)
        when {
            full != null -> fail(jobId, full, RecordingError.NoSpace)
            giveUp ->
                fail(
                    jobId,
                    RecordingProblem.TEMPORARY,
                    "Storage kept refusing part of the recording. Try again later.",
                )
            failure == null -> pump(jobId)
        }
    }

    private fun persistNow(jobId: String) {
        synchronized(persistLock) { writeSnapshot(setOf(jobId)) }
    }

    private fun schedulePersist(jobId: String) {
        val wait =
            synchronized(lock) {
                dirty += jobId
                if (persistScheduled) return
                persistScheduled = true
                ((saved[jobId]?.segments?.size ?: 0) / 300.0).coerceIn(1.0, 5.0).seconds
            }
        scope.launch {
            delay(wait)
            synchronized(persistLock) { writeSnapshot(null) }
        }
    }

    private fun writeSnapshot(ids: Set<String>?) {
        val snapshot =
            synchronized(lock) {
                val chosen = ids ?: dirty.toSet()
                dirty -= chosen
                if (ids == null) persistScheduled = false
                chosen.mapNotNull { id ->
                    saved[id]?.let { it to uploadedFiles.remove(id).orEmpty() }
                }
            }
        val free = freeBytes()
        for ((job, files) in snapshot) {
            val directory = File(root, job.id)
            val written = write(job, directory)
            if (files.isEmpty()) continue
            if (written && free < ROOMY_BYTES && !job.isFinished) {
                files.forEach { File(directory, it).delete() }
                continue
            }
            synchronized(lock) {
                if (job.id !in saved) return@synchronized
                val kept = if (written) keptFiles else uploadedFiles
                kept.getOrPut(job.id) { mutableListOf() } += files
            }
        }
        if (free < TIGHT_BYTES) giveBackRoom()
    }

    // Uploaded files stay until Cap has the whole recording, so that it can still be saved or
    // uploaded again if its Cap disappears. A phone that runs short stops keeping new ones, which
    // leaves the start of the recording in one piece, and only then gives back the rest.
    private fun giveBackRoom() {
        val spent =
            synchronized(lock) {
                keptFiles.keys
                    .filter { saved[it]?.isFinished == false }
                    .flatMap { id ->
                        keptFiles.remove(id).orEmpty().map { File(File(root, id), it) }
                    }
            }
        spent.forEach { it.delete() }
    }

    private fun write(job: RecordingJob, directory: File): Boolean {
        if (!directory.isDirectory) return false
        return try {
            val bytes = CapJson.json.encodeToString(job).toByteArray()
            val manifest = File(directory, JOB_FILE)
            val pending = File(directory, PENDING_JOB_FILE)
            if (pending.isFile) {
                pending.writeAtomically(bytes)
                Files.move(
                    pending.toPath(),
                    manifest.toPath(),
                    StandardCopyOption.ATOMIC_MOVE,
                    StandardCopyOption.REPLACE_EXISTING,
                )
            } else {
                try {
                    manifest.writeAtomically(bytes)
                } catch (_: IOException) {
                    pending.writeAtomically(bytes)
                    return false
                }
            }
            true
        } catch (_: IOException) {
            false
        } catch (_: SerializationException) {
            false
        }
    }

    private fun loadJobs(): Map<String, RecordingJob> {
        val at = now()
        val found = mutableMapOf<String, RecordingJob>()
        for (item in root.listFiles().orEmpty()) {
            if (item.name == PICTURES) continue
            val job =
                read(File(item, PENDING_JOB_FILE))?.takeIf { it.id == item.name }
                    ?: read(File(item, JOB_FILE))?.takeIf { it.id == item.name }
            if (job != null) {
                found[job.id] = job
            } else if (isAbandoned(item, at)) {
                item.deleteRecursively()
            }
        }
        return found
    }

    private fun read(file: File): RecordingJob? =
        try {
            CapJson.json.decodeFromString<RecordingJob>(file.readText())
        } catch (_: IOException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }

    private fun isAbandoned(item: File, at: Instant): Boolean {
        val latest = (item.listFiles().orEmpty().asList() + item).maxOf { it.lastModified() }
        return Duration.between(Instant.ofEpochMilli(latest), at) > ABANDONED_AFTER
    }

    companion object {
        internal const val MAX_CONCURRENT_UPLOADS = 3
        internal const val MAX_SEGMENT_ATTEMPTS = 20
        internal const val JOB_FILE = "job.json"
        private const val PICTURES = "pictures"
        private const val PICTURE_MAX_BYTES = 16L * 1024 * 1024
        internal const val ROOMY_BYTES = 1024L * 1024 * 1024
        internal const val TIGHT_BYTES = 300L * 1024 * 1024
        private const val PENDING_JOB_FILE = "job.pending.json"
        internal val TARGET_LIFETIME: Duration = Duration.ofMinutes(25)
        internal val ABANDONED_AFTER: Duration = Duration.ofSeconds(30)

        private val active = mutableSetOf<String>()

        fun markActive(jobId: String, isActive: Boolean) {
            synchronized(active) { if (isActive) active += jobId else active -= jobId }
        }

        fun isActive(jobId: String): Boolean = synchronized(active) { jobId in active }

        internal fun retryDelay(failures: Int): kotlin.time.Duration =
            minOf(30.0, 0.5 * 2.0.pow(minOf(failures, 7) - 1)).seconds
    }
}
