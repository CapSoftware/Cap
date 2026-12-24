package so.cap.mobile.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.work.Data
import androidx.work.WorkInfo
import java.io.IOException
import java.util.UUID
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.CredentialSnapshot
import so.cap.kit.PendingUpload
import so.cap.kit.ScreenshotProject
import so.cap.kit.UploadCreated
import so.cap.kit.UploadPhase as ServerPhase
import so.cap.kit.UploadRequest
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.home.copyLink
import so.cap.mobile.services.UploadWorker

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

class UploadJob(val fileName: String) {
    /** Its own screen is open and says how it goes, so a toast would only repeat it. */
    var isWatched = false

    val id = UUID.randomUUID().toString()
    var phase: UploadPhase by mutableStateOf(UploadPhase.Preparing)
    var capId: String? by mutableStateOf(null)
    var shareUrl: String? by mutableStateOf(null)

    /** What it looks like, while it waits for a network and has no Cap yet. */
    var picture: Bitmap? by mutableStateOf(null)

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
        jobs += job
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

enum class RestoredUpload {
    Follow,
    Finish,
    Fail,
}

fun restoredUpload(record: PendingUpload, hasWork: Boolean): RestoredUpload =
    when {
        hasWork -> RestoredUpload.Follow
        record.state == PendingUpload.State.UPLOADED -> RestoredUpload.Finish
        else -> RestoredUpload.Fail
    }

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

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val queue = UploadQueue(scope, services.vault)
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

    private fun own(userId: String) {
        if (queue.switchTo(userId)) {
            for (record in services.pendingUploads.records.filter { it.userId == userId }) {
                val job = UploadJob(record.title)
                job.capId = record.capId
                job.shareUrl = record.shareUrl
                job.phase =
                    if (record.state == PendingUpload.State.UPLOADED) {
                        UploadPhase.Finishing
                    } else {
                        UploadPhase.Uploading(0.0)
                    }
                jobs += job
                restore(job, record)
            }
        }
    }

    fun dismiss(job: UploadJob) {
        if (!job.isActive) jobs.remove(job)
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
        val name =
            title
                ?: try {
                    readPicked {
                        when (source) {
                            UploadSource.Photos ->
                                if (pickedType(resolver, uri).startsWith("image/")) {
                                    "Photo"
                                } else {
                                    "Video from Photos"
                                }
                            UploadSource.Files -> displayName(resolver, uri) ?: "Video"
                        }
                    }
                } catch (_: UploadPreparationException) {
                    "Video"
                }
        val job = UploadJob(name)
        val kind =
            try {
                readPicked {
                    if (pickedType(resolver, uri).startsWith("image/")) LiveKind.Image
                    else LiveKind.Video
                }
            } catch (_: UploadPreparationException) {
                LiveKind.Video
            }
        val owner = UploadOwner(session.credentials.userId, session.organizationId)
        val called = title ?: name.takeIf { source == UploadSource.Photos }
        start(
            job,
            owner,
            uri,
            called,
            folderId,
            kind,
            ::copyLink.takeIf { copyShareLink },
            screenshot,
        )
        return job
    }

    /** [copyLink] puts the link on the clipboard, and the notice says so. */
    fun share(
        uri: Uri,
        title: String,
        isVideo: Boolean,
        owner: UploadOwner,
        folderId: String?,
        copyLink: (String) -> Unit,
    ): UploadJob {
        own(owner.userId)
        val job = UploadJob(title)
        val kind = if (isVideo) LiveKind.Video else LiveKind.Image
        start(job, owner, uri, title, folderId, kind, copyLink)
        return job
    }

    private fun start(
        job: UploadJob,
        owner: UploadOwner,
        uri: Uri,
        title: String?,
        folderId: String?,
        kind: LiveKind,
        copyLink: ((String) -> Unit)?,
        screenshot: ScreenshotProject? = null,
    ) {
        queue.launch(job) {
            val notice = notifications.temporaryPreparation(job.fileName, kind)
            withPreparationNotice(
                show = { notifications.post(job.id, notice) },
                visible = { notifications.isPosted(job.id) },
            ) {
                run(job, owner, uri, title, folderId, kind, copyLink, screenshot)
            }
        }
    }

    private suspend fun run(
        job: UploadJob,
        owner: UploadOwner,
        uri: Uri,
        title: String?,
        folderId: String?,
        kind: LiveKind,
        copyLink: ((String) -> Unit)?,
        screenshot: ScreenshotProject?,
    ) {
        var prepared: PreparedUpload? = null
        var handedOff = false
        try {
            val upload =
                withContext(Dispatchers.IO) {
                    MediaProbe(resolver, services.pendingUploads.directory).prepare(uri, title)
                }
            prepared = upload
            if (upload.size <= 0) {
                throw UploadPreparationException(UploadPreparationException.EMPTY)
            }
            val created =
                createUpload(
                    job,
                    upload,
                    UploadRequest(
                        organizationId = owner.organizationId,
                        folderId = folderId,
                        fileName = upload.fileName,
                        contentType = upload.contentType,
                        contentLength = upload.size,
                        durationSeconds = upload.durationSeconds,
                        width = upload.width,
                        height = upload.height,
                        fps = upload.fps,
                    ),
                )
            if (CapId.parse(created.id) == null) throw CapApiException(CapApiError.InvalidResponse)
            val record =
                PendingUpload(
                    capId = created.id,
                    shareUrl = created.shareUrl,
                    rawFileKey = created.rawFileKey,
                    contentLength = upload.size,
                    title = job.fileName,
                    userId = owner.userId,
                    isImage = upload.isImage,
                    sourceFile = upload.file.path,
                    temporaryBody = null,
                    linkCopied = copyLink != null,
                    screenshot = screenshot,
                )
            services.pendingUploads.add(record)
            withContext(Dispatchers.IO) {
                if (upload.isImage) notifications.art.saveImage(created.id, upload.file)
                else notifications.art.saveVideo(created.id, upload.file)
            }
            notifications.post(
                Notifications.uploadId(created.id),
                notifications.upload(
                    job.fileName,
                    kind,
                    LiveState(
                        LivePhase.Preparing,
                        capId = created.id,
                        shareUrl = created.shareUrl,
                        linkCopied = copyLink != null,
                    ),
                    stale = false,
                ),
            )
            notifications.cancel(job.id)
            UploadWorker.start(
                services.workManager,
                record,
                upload.fileName,
                upload.contentType,
                created.upload,
            )
            handedOff = true
            copyLink?.invoke(created.shareUrl)
            job.capId = created.id
            job.shareUrl = created.shareUrl
            job.phase = UploadPhase.Uploading(0.0)
            session?.refreshLibraries()
            follow(job, created.id)
        } catch (error: UploadPreparationException) {
            failed(job, kind, error.message ?: FAILED)
        } catch (error: CapApiException) {
            failed(job, kind, error.error.description)
        } catch (_: IOException) {
            failed(job, kind, NOT_SAVED)
        } finally {
            if (!handedOff) prepared?.file?.delete()
            if (job.phase !is UploadPhase.Failed) notifications.cancel(job.id)
        }
    }

    // Without a network it waits for one. With a network that leads nowhere it says so.
    private suspend fun createUpload(
        job: UploadJob,
        upload: PreparedUpload,
        request: UploadRequest,
    ): UploadCreated {
        while (true) {
            try {
                return services.api.createUpload(request)
            } catch (error: CapApiException) {
                if (error.error != CapApiError.Offline) throw error
                if (applicationContext.online().first()) throw error
            }
            if (job.picture == null) {
                job.picture =
                    withContext(Dispatchers.IO) {
                        if (upload.isImage) {
                            notifications.art.saveImage(job.id, upload.file)
                            notifications.art.of(job.id)
                        } else {
                            videoFrame(upload.file, atSeconds = 0.0, OutgoingCaps.PICTURE_WIDTH)
                        }
                    }
            }
            applicationContext.online().first { it }
        }
    }

    private fun copyLink(link: String) {
        applicationContext
            .getSystemService(ClipboardManager::class.java)
            .setPrimaryClip(
                ClipData.newPlainText(
                    applicationContext.getString(R.string.cap_link_clip_label),
                    link,
                )
            )
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            session
                ?.toasts
                ?.show(
                    applicationContext.getString(R.string.cap_link_copied),
                    CapIcons.Link,
                )
        }
    }

    private fun failed(job: UploadJob, kind: LiveKind, message: String) {
        job.phase = UploadPhase.Failed(message)
        if (applicationContext.capOnScreen()) {
            notifications.cancel(job.id)
            return
        }
        notifications.post(
            job.id,
            notifications.upload(
                job.fileName,
                kind,
                LiveState(LivePhase.Failed, message = message),
                stale = false,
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

    private fun restore(job: UploadJob, record: PendingUpload) {
        scope.launch {
            val hasWork =
                services.workManager
                    .getWorkInfosForUniqueWorkFlow(UploadWorker.workName(record.capId))
                    .first()
                    .isNotEmpty()
            when (restoredUpload(record, hasWork)) {
                RestoredUpload.Follow -> Unit
                RestoredUpload.Finish ->
                    UploadWorker.start(
                        services.workManager,
                        record,
                        fileName = record.title,
                        contentType = "",
                        target = null,
                    )
                RestoredUpload.Fail -> {
                    try {
                        services.pendingUploads.remove(record.capId)
                    } catch (_: IOException) {}
                    job.phase = UploadPhase.Failed(INTERRUPTED)
                    return@launch
                }
            }
            follow(job, record.capId)
        }
    }

    private fun follow(job: UploadJob, capId: String) {
        scope.launch {
            val finished =
                services.workManager
                    .getWorkInfosForUniqueWorkFlow(UploadWorker.workName(capId))
                    .mapNotNull { it.lastOrNull() }
                    .onEach {
                        if (it.state == WorkInfo.State.RUNNING) progress(job, it.progress)
                    }
                    .first { it.state.isFinished }
            when (finished.state) {
                WorkInfo.State.SUCCEEDED -> done(job, capId)
                WorkInfo.State.FAILED ->
                    job.phase =
                        UploadPhase.Failed(
                            finished.outputData.getString(UploadWorker.MESSAGE) ?: FAILED
                        )
                else -> jobs.remove(job)
            }
        }
    }

    private fun progress(job: UploadJob, progress: Data) {
        if (!job.isActive) return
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
        const val INTERRUPTED = "The upload stopped before it could start. Try again."
        const val NOT_SAVED = "Cap couldn't save the upload on this device. Try again."
        const val LOOM_TITLE = "Loom import"
    }
}
