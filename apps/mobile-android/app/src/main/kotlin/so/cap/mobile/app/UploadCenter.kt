package so.cap.mobile.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.text.format.Formatter
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.core.net.toUri
import androidx.work.Data
import androidx.work.WorkInfo
import androidx.work.await
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.CredentialSnapshot
import so.cap.kit.PendingUpload
import so.cap.kit.ScreenshotProject
import so.cap.kit.StagedFile
import so.cap.kit.UploadPhase as ServerPhase
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.home.copyLink
import so.cap.mobile.services.CapDeletionWorker
import so.cap.mobile.services.UploadWorker
import so.cap.mobile.services.kind

sealed interface UploadPhase {
    data object Preparing : UploadPhase

    data class Uploading(val fraction: Double) : UploadPhase

    data object Finishing : UploadPhase

    data class Done(val shareUrl: String, val capId: String) : UploadPhase

    data class Failed(val message: String) : UploadPhase
}

enum class UploadSource {
    Photos,
    Files,
}

class UploadOwner(val userId: String, val organizationId: String?)

class UploadJob(val fileName: String, val id: String = UUID.randomUUID().toString()) {
    /** Its own screen is open and says how it goes, so a toast would only repeat it. */
    var isWatched = false

    var phase: UploadPhase by mutableStateOf(UploadPhase.Preparing)
    var capId: String? by mutableStateOf(null)
    var shareUrl: String? by mutableStateOf(null)

    var folderId: String? by mutableStateOf(null)

    /** How much of the phone the copy takes up that Cap keeps until it has been sent. */
    var keptBytes: Long? by mutableStateOf(null)

    /** Handed to Android, which starts it when there is a network. */
    var isQueued: Boolean by mutableStateOf(false)

    /** It didn't get through the last time, and goes again by itself. */
    var isHeldUp: Boolean by mutableStateOf(false)

    /** After it failed: whether Cap still has what was picked, so that it can go again. */
    var canRetry: Boolean by mutableStateOf(false)

    val isActive: Boolean
        get() =
            when (phase) {
                UploadPhase.Preparing,
                is UploadPhase.Uploading,
                UploadPhase.Finishing -> true
                is UploadPhase.Done,
                is UploadPhase.Failed -> false
            }

    val fraction: Double
        get() =
            when (val current = phase) {
                is UploadPhase.Uploading -> current.fraction
                UploadPhase.Finishing,
                is UploadPhase.Done -> 1.0
                UploadPhase.Preparing,
                is UploadPhase.Failed -> 0.0
            }
}

class UploadQueue(private val scope: CoroutineScope, vault: CredentialVault) {
    private val tasks = mutableMapOf<UploadJob, Job>()
    private val watches = mutableMapOf<String, Pair<Job, () -> Unit>>()
    private var userId: String? = null

    val jobs = mutableStateListOf<UploadJob>()

    init {
        vault.observe(::credentialsChanged)
    }

    fun switchTo(userId: String): Boolean =
        synchronized(watches) {
            if (this.userId == userId) return false
            this.userId = userId
            true
        }

    fun launch(job: UploadJob, work: suspend () -> Unit) {
        if (job !in jobs) jobs += job
        val task =
            scope.launch(start = CoroutineStart.LAZY) {
                try {
                    work()
                } finally {
                    synchronized(watches) { tasks.remove(job) }
                }
            }
        synchronized(watches) { tasks[job] = task }
        task.start()
    }

    fun forget(job: UploadJob) {
        jobs.remove(job)
        synchronized(watches) { tasks.remove(job) }?.cancel()
    }

    fun watch(capId: String, onEnd: () -> Unit, work: suspend () -> Unit): Job {
        lateinit var task: Job
        task =
            scope.launch(start = CoroutineStart.LAZY) {
                try {
                    work()
                } finally {
                    synchronized(watches) {
                        if (watches[capId]?.first === task) watches.remove(capId)
                    }
                }
            }
        synchronized(watches) { watches.put(capId, task to onEnd) }?.first?.cancel()
        task.start()
        return task
    }

    private fun credentialsChanged(credentials: CredentialSnapshot?) {
        val preparing: List<Job>
        val ended: List<Pair<Job, () -> Unit>>
        synchronized(watches) {
            if (credentials?.userId == userId) return
            userId = null
            preparing = tasks.values.toList()
            tasks.clear()
            ended = watches.values.toList()
            watches.clear()
        }
        jobs.clear()
        preparing.forEach { it.cancel() }
        for ((task, onEnd) in ended) {
            task.cancel()
            onEnd()
        }
    }
}

suspend fun watchLoomImport(
    api: CapApi,
    capId: String,
    progress: suspend (Double) -> Unit,
    imported: () -> Unit,
    failed: () -> Unit,
    stopped: () -> Unit,
) {
    var wait = 5.seconds
    repeat(LOOM_IMPORT_CHECKS) {
        delay(wait)
        wait = minOf(wait + 3.seconds, 20.seconds)
        val status =
            try {
                api.capStatuses(listOf(capId)).firstOrNull { it.id == capId }
            } catch (_: CapApiException) {
                null
            } ?: return@repeat
        val upload = status.upload
        if (upload == null || upload.phase == ServerPhase.COMPLETE) {
            imported()
            return
        }
        if (upload.phase == ServerPhase.ERROR) {
            failed()
            return
        }
        progress(upload.fractionCompleted)
    }
    stopped()
}

const val LOOM_IMPORT_CHECKS = 120

internal val PREPARATION_TIMEOUT = 10.minutes

internal suspend fun withPreparationNotice(
    show: () -> Unit,
    visible: () -> Boolean,
    prepare: suspend () -> Unit,
) = coroutineScope {
    show()
    val renewal = launch {
        while (true) {
            delay(PREPARATION_TIMEOUT / 2)
            if (!visible()) break
            show()
        }
    }
    try {
        prepare()
    } finally {
        renewal.cancel()
    }
}

class UploadCenter(private val services: AppServices, context: Context) {
    private val applicationContext = context.applicationContext
    private val resolver = context.contentResolver
    private val notifications
        get() = services.notifications

    private val uploads
        get() = services.pendingUploads

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val queue = UploadQueue(scope, services.vault)
    private val stopped = mutableMapOf<String, Job>()
    private var attached: SessionModel? = null
    private val session: SessionModel?
        get() = attached?.takeIf { it.credentials == services.vault.credentials }

    val jobs: SnapshotStateList<UploadJob>
        get() = queue.jobs

    val visibleJob: UploadJob?
        get() = jobs.lastOrNull { it.isActive } ?: jobs.lastOrNull()

    val outgoing: OutgoingCaps
        get() = services.outgoing

    fun attach(session: SessionModel) {
        own(session.credentials.userId)
        attached = session
    }

    /** It is safe on this phone, and goes by itself as soon as it can. */
    fun isWaiting(job: UploadJob): Boolean =
        job.isQueued && (job.isHeldUp || services.outgoing.isOffline)

    private fun own(userId: String) {
        if (!queue.switchTo(userId)) return
        for (record in uploads.records.filter { it.userId == userId }) {
            val job = record.job()
            val failure = record.failure
            when {
                failure != null -> {
                    job.fail(failure, canRetry = true)
                    jobs += job
                }
                record.file == null -> queue.launch(job) { keep(job, record, wasClosed = true) }
                else -> queue.launch(job) { send(job) }
            }
        }
    }

    private fun PendingUpload.job(): UploadJob {
        val job = UploadJob(title, id)
        job.folderId = folderId
        job.keptBytes = file?.size
        job.capId = cap?.id
        job.shareUrl = cap?.shareUrl
        job.phase =
            when {
                state == PendingUpload.State.UPLOADED -> UploadPhase.Finishing
                cap != null -> UploadPhase.Uploading(0.0)
                else -> UploadPhase.Preparing
            }
        return job
    }

    private fun UploadJob.fail(message: String, canRetry: Boolean) {
        this.canRetry = canRetry
        capId = null
        shareUrl = null
        isQueued = false
        phase = UploadPhase.Failed(message)
    }

    /** Takes a failed or finished one out of the list. What Cap kept of it goes with it. */
    fun dismiss(job: UploadJob) {
        if (!job.isActive) giveUp(job)
    }

    /** Stops it for good, wherever it is, and takes back the Cap the server has made for it. */
    fun giveUp(job: UploadJob) {
        queue.forget(job)
        val record = uploads.of(job.id) ?: return
        scope.launch { giveUp(record) }
    }

    suspend fun giveUp(record: PendingUpload) {
        val workManager = services.workManager
        workManager.cancelUniqueWork(UploadWorker.workName(record.id)).await()
        // It may have got its Cap while it was being stopped.
        val last = uploads.of(record.id) ?: record
        withContext(Dispatchers.IO) {
            try {
                uploads.remove(record.id)
            } catch (_: IOException) {}
        }
        last.cap?.let { cap ->
            CapDeletionWorker.enqueue(workManager, cap.id, record.userId).await()
            notifications.cancel(cap.id)
        }
        notifications.cancel(record.id)
        notifications.cancel(Notifications.uploadId(record.id))
    }

    /**
     * Stops it at once. True while it can still go on with [resume]: that is over when the message
     * with Undo is gone, and then it's given up.
     */
    fun stop(job: UploadJob): Boolean {
        queue.forget(job)
        val record = uploads.of(job.id) ?: return false
        if (record.file == null) {
            scope.launch { giveUp(record) }
            return false
        }
        stopped[record.id] = scope.launch {
            services.workManager.cancelUniqueWork(UploadWorker.workName(record.id)).await()
            notifications.cancel(record.id)
            notifications.cancel(Notifications.uploadId(record.id))
            val reason = applicationContext.getString(R.string.library_you_stopped)
            withContext(Dispatchers.IO) {
                try {
                    uploads.update(record.id) { it.copy(failure = reason) }
                } catch (_: IOException) {}
            }
            delay(CapDeletions.UNDO_WINDOW)
            stopped.remove(record.id)
            giveUp(record)
        }
        return true
    }

    fun resume(id: String) {
        val stopping = stopped.remove(id) ?: return
        scope.launch {
            stopping.cancelAndJoin()
            retry(id)
        }
    }

    /** Goes again now, with what Cap kept of it. */
    fun retry(id: String) {
        val record = uploads.of(id) ?: return
        val job = jobs.firstOrNull { it.id == id } ?: record.job()
        if (job.phase is UploadPhase.Failed || job !in jobs) {
            job.phase = UploadPhase.Preparing
            queue.launch(job) {
                val again =
                    withContext(Dispatchers.IO) { uploads.update(id) { it.copy(failure = null) } }
                if (again == null) jobs.remove(job)
                else if (again.file == null) keep(job, again) else send(job, startNow = true)
            }
        } else if (job.isQueued) {
            UploadWorker.start(services.workManager, id, startNow = true)
        }
    }

    /** Null when nobody is signed in. A [title] is what the Cap is called instead of its file. */
    fun enqueue(
        uri: Uri,
        source: UploadSource,
        folderId: String?,
        copyShareLink: Boolean = false,
        title: String? = null,
        screenshot: ScreenshotProject? = null,
    ): UploadJob? {
        val session = session ?: return null
        val kind =
            try {
                readPicked {
                    if (pickedType(resolver, uri).startsWith("image/")) LiveKind.Image
                    else LiveKind.Video
                }
            } catch (_: UploadPreparationException) {
                LiveKind.Video
            }
        val name =
            title
                ?: when (source) {
                    UploadSource.Photos ->
                        if (kind == LiveKind.Image) "Photo" else "Video from Photos"
                    UploadSource.Files ->
                        try {
                            readPicked { displayName(resolver, uri) }
                        } catch (_: UploadPreparationException) {
                            null
                        } ?: "Video"
                }
        val owner = UploadOwner(session.credentials.userId, session.organizationId)
        return start(owner, uri, name, folderId, kind, copyShareLink, screenshot)
    }

    fun share(
        uri: Uri,
        title: String,
        isVideo: Boolean,
        owner: UploadOwner,
        folderId: String?,
        copiedTogether: Boolean,
    ): UploadJob {
        own(owner.userId)
        val kind = if (isVideo) LiveKind.Video else LiveKind.Image
        return start(
            owner,
            uri,
            title,
            folderId,
            kind,
            copyShareLink = true,
            copiedTogether = copiedTogether,
        )
    }

    private fun start(
        owner: UploadOwner,
        uri: Uri,
        title: String,
        folderId: String?,
        kind: LiveKind,
        copyShareLink: Boolean,
        screenshot: ScreenshotProject? = null,
        copiedTogether: Boolean = false,
    ): UploadJob {
        val record =
            PendingUpload(
                userId = owner.userId,
                organizationId = owner.organizationId,
                folderId = folderId,
                title = title,
                isImage = kind == LiveKind.Image,
                pickedFrom = uri.toString(),
                linkCopied = copyShareLink,
                copiedTogether = copiedTogether,
                screenshot = screenshot,
            )
        val job = record.job()
        queue.launch(job) { keep(job, record) }
        return job
    }

    /** Copies what was picked, so that it can be sent whenever there is a network. */
    private suspend fun keep(
        job: UploadJob,
        record: PendingUpload,
        wasClosed: Boolean = false,
    ) {
        try {
            val notice = notifications.temporaryPreparation(record.title, record.kind)
            withPreparationNotice(
                show = { notifications.post(job.id, notice) },
                visible = { notifications.isPosted(job.id) },
            ) {
                job.keptBytes = withContext(Dispatchers.IO) { copy(record) }.size
            }
            send(job)
        } catch (error: NotEnoughRoomException) {
            val message =
                applicationContext.getString(
                    R.string.upload_no_room,
                    Formatter.formatShortFileSize(applicationContext, error.bytes),
                )
            failed(job, record, message, canRetry = true)
        } catch (error: UploadPreparationException) {
            val message =
                if (wasClosed) applicationContext.getString(R.string.upload_not_kept)
                else error.message ?: FAILED
            failed(job, record, message, canRetry = false)
        } catch (_: IOException) {
            failed(job, record, NOT_SAVED, canRetry = false)
        }
    }

    // Cap can be closed before the copy is whole. With the permission kept it copies it again.
    private suspend fun copy(record: PendingUpload): StagedFile {
        val uri = record.pickedFrom.toUri()
        val permission = Intent.FLAG_GRANT_READ_URI_PERMISSION
        val isKept =
            try {
                resolver.takePersistableUriPermission(uri, permission)
                true
            } catch (_: SecurityException) {
                false
            }
        uploads.add(record)
        val file = MediaProbe(applicationContext, uploads.directory).prepare(uri, record.title)
        var isRecorded = false
        try {
            if (file.size <= 0) throw UploadPreparationException(UploadPreparationException.EMPTY)
            currentCoroutineContext().ensureActive()
            val online = !services.outgoing.isOffline
            isRecorded =
                uploads.update(record.id) {
                    it.copy(file = file, linkCopied = it.linkCopied && online)
                } != null
            if (!isRecorded) throw CancellationException("Given up while it was being copied")
        } catch (error: CancellationException) {
            uploads.remove(record.id)
            throw error
        } finally {
            if (!isRecorded) File(file.path).delete()
        }
        if (isKept) resolver.releasePersistableUriPermission(uri, permission)
        return file
    }

    private suspend fun send(job: UploadJob, startNow: Boolean = false) {
        UploadWorker.start(services.workManager, job.id, startNow).await()
        val record = uploads.of(job.id)
        if (services.outgoing.isOffline && record != null) {
            notifications.post(
                job.id,
                notifications.upload(
                    record.title,
                    record.kind,
                    LiveState(LivePhase.Waiting, capId = record.cap?.id),
                    stale = false,
                ),
            )
        } else {
            notifications.cancel(job.id)
        }
        follow(job)
    }

    private suspend fun failed(
        job: UploadJob,
        record: PendingUpload,
        message: String,
        canRetry: Boolean,
    ) {
        withContext(Dispatchers.IO) {
            try {
                if (canRetry) uploads.update(record.id) { it.copy(failure = message) }
                else uploads.remove(record.id)
            } catch (_: IOException) {}
        }
        job.fail(message, canRetry)
        if (applicationContext.capOnScreen()) {
            notifications.cancel(job.id)
            return
        }
        notifications.post(
            job.id,
            notifications.upload(
                record.title,
                record.kind,
                LiveState(LivePhase.Failed, message = message),
                stale = false,
                retry = record.id.takeIf { canRetry },
            ),
        )
    }

    suspend fun importLoom(url: String): CapId? {
        val result = services.api.importLoom(url)
        val session = session
        session?.refreshLibraries()
        session?.toasts?.show("Importing from Loom", icon = CapIcons.Download)
        trackImport(result.id)
        return CapId.parse(result.id)
    }

    private fun trackImport(capId: String) {
        queue.watch(capId, onEnd = { notifications.cancel(capId) }) {
            followLoomImport(
                api = services.api,
                capId = capId,
                show = { state, stale ->
                    notifications.post(
                        capId,
                        notifications.upload(LOOM_TITLE, LiveKind.Loom, state, stale),
                    )
                },
                clear = { notifications.cancel(capId) },
            )
        }
    }

    private suspend fun follow(job: UploadJob) {
        val finished =
            services.workManager
                .getWorkInfosForUniqueWorkFlow(UploadWorker.workName(job.id))
                .mapNotNull { it.lastOrNull() }
                .onEach { if (!it.state.isFinished) note(job, it) }
                .first { it.state.isFinished }
        when (finished.state) {
            WorkInfo.State.SUCCEEDED -> {
                val capId = finished.outputData.getString(UploadWorker.CAP_ID) ?: return
                job.capId = capId
                job.shareUrl = finished.outputData.getString(UploadWorker.SHARE_URL)
                done(job, capId)
            }
            WorkInfo.State.FAILED -> {
                val message = finished.outputData.getString(UploadWorker.MESSAGE) ?: FAILED
                job.fail(message, canRetry = uploads.of(job.id) != null)
                session?.refreshLibraries()
            }
            else -> jobs.remove(job)
        }
    }

    private fun note(job: UploadJob, work: WorkInfo) {
        val isRunning = work.state == WorkInfo.State.RUNNING
        job.isQueued = !isRunning
        job.isHeldUp = !isRunning && work.runAttemptCount > 0
        // It goes when it has all been sent, a moment before its work says so.
        val record = uploads.of(job.id) ?: return
        val cap = record.cap
        if (cap?.id != job.capId) {
            job.capId = cap?.id
            job.shareUrl = cap?.shareUrl
            job.phase = if (cap == null) UploadPhase.Preparing else UploadPhase.Uploading(0.0)
            session?.refreshLibraries()
            // From Android 13 on the phone says what was copied itself.
            if (
                cap != null &&
                    record.linkCopied &&
                    Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
            ) {
                session
                    ?.toasts
                    ?.show(applicationContext.getString(R.string.cap_link_copied), CapIcons.Link)
            }
        }
        if (isRunning && cap != null) progress(job, work.progress)
    }

    private fun progress(job: UploadJob, progress: Data) {
        job.phase =
            when {
                progress.getBoolean(UploadWorker.FINISHING, false) -> UploadPhase.Finishing
                progress.hasKeyWithValueOfType(
                    UploadWorker.FRACTION,
                    Double::class.javaObjectType,
                ) -> UploadPhase.Uploading(progress.getDouble(UploadWorker.FRACTION, 0.0))
                else -> return
            }
    }

    private fun done(job: UploadJob, capId: String) {
        job.phase = UploadPhase.Done(job.shareUrl.orEmpty(), capId)
        val session = session ?: return
        session.refreshLibraries()
        if (job.isWatched) return
        val toasts = session.toasts
        toasts.show(
            applicationContext.getString(R.string.upload_done),
            CapIcons.Upload,
            action =
                Toast.Action(applicationContext.getString(R.string.cap_action_copy_link)) {
                    copyLink(applicationContext, job.shareUrl.orEmpty(), toasts)
                },
        )
    }

    private companion object {
        const val FAILED = "The upload failed. Try again."
        const val NOT_SAVED = "Cap couldn't save the upload on this device. Try again."
        const val LOOM_TITLE = "Loom import"
    }
}
