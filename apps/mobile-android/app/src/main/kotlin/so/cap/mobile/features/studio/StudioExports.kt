package so.cap.mobile.features.studio

import android.content.Context
import android.content.res.Resources
import android.net.Uri
import android.os.SystemClock
import androidx.annotation.StringRes
import androidx.work.WorkManager
import java.io.File
import java.io.IOException
import kotlin.math.ceil
import kotlin.math.max
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import so.cap.kit.CapJson
import so.cap.kit.CaptionTrack
import so.cap.kit.EditRange
import so.cap.kit.HideFollowing
import so.cap.kit.RemainingTime
import so.cap.kit.SocialAspect
import so.cap.kit.StudioProject
import so.cap.kit.changingHidden
import so.cap.kit.fixedWith
import so.cap.mobile.R
import so.cap.mobile.app.Notifications
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadSource
import so.cap.mobile.services.StudioExportWorker

/** Something that is exporting and can be stopped. */
fun interface StudioExportHandle {
    fun cancel()
}

/** Everything an export is made from, so it can start again after Android stops the app. */
@Serializable
data class StudioExportRequest(
    val project: StudioProject,
    val aspects: List<SocialAspect?>,
    val quality: ExportQuality,
    val motionBlur: Boolean,
    val destination: ExportDestination? = null,
)

/** The time left as people say it: whole minutes, and steps of five or ten seconds at the end. */
fun exportTimeLeft(resources: Resources, seconds: Long?): String =
    when {
        seconds == null -> resources.getString(R.string.export_time_unknown)
        seconds in 1..55 -> {
            val step = if (seconds <= 15) 5 else 10
            val shown = ((seconds + step - 1) / step * step).toInt()
            resources.getQuantityString(R.plurals.export_time_seconds, shown, shown)
        }
        seconds > 0 -> timeLeft(resources, max(seconds, 60))
        else -> timeLeft(resources, 0)
    }

sealed interface StudioExportState {
    val request: StudioExportRequest

    data class Running(
        override val request: StudioExportRequest,
        val index: Int,
        val fraction: Float,
        /** Seconds left, once that can be told. */
        val remaining: Long?,
    ) : StudioExportState {
        val whole: Float
            get() = ((index + fraction) / request.aspects.size).coerceIn(0f, 1f)
    }

    data class Finished(
        override val request: StudioExportRequest,
        val result: StudioBatchResult,
        /** Set when the video went where it was asked to with its editor off the screen. */
        val delivery: StudioDelivery? = null,
    ) : StudioExportState
}

/** What Home says about an export whose editor is closed. */
data class StudioExportNews(val projectId: String, @StringRes val message: Int, val percent: Int)

internal fun StudioExportState.news(): StudioExportNews {
    val id = request.project.id
    return when (this) {
        is StudioExportState.Running ->
            StudioExportNews(id, R.string.export_home_running, (whole * 100).toInt())
        is StudioExportState.Finished ->
            StudioExportNews(
                id,
                when {
                    result is StudioBatchResult.Failed -> R.string.export_stopped
                    delivery is StudioDelivery.Phone -> R.string.export_saved
                    else -> R.string.export_ready
                },
                100,
            )
    }
}

sealed interface StudioDelivery {
    data class Link(val upload: UploadJob) : StudioDelivery

    data object Phone : StudioDelivery
}

/**
 * The export under way, which goes on when its editor closes or Cap leaves the screen. There is one
 * at a time: it already keeps every codec busy. Call it on the main thread.
 */
class StudioExports(
    private val context: Context,
    private val projects: StudioProjects,
    private val notifications: Notifications,
    work: Lazy<WorkManager>,
    private val uploads: UploadCenter,
) {
    // Home follows an export from its first frame, long before there is any work to hand over.
    private val work by work
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    // One at a time, so a request is written before it is removed.
    private val files = CoroutineScope(SupervisorJob() + Dispatchers.IO.limitedParallelism(1))
    private val current = MutableStateFlow<StudioExportState?>(null)
    private var begun: Job? = null
    private var batch: StudioBatch? = null
    private var delivering: Job? = null
    private var watched: String? = null

    /** The only video the last export left in Movies. */
    private var inMovies: Uri? = null

    val state: StateFlow<StudioExportState?> = current.asStateFlow()

    /**
     * [followed] is the project once its editor has followed what is hidden in it. If the editor
     * closes first, the following is done here.
     */
    fun start(
        request: StudioExportRequest,
        captions: CaptionTrack?,
        followed: Deferred<StudioProject>? = null,
    ): StudioExportHandle {
        cancel()
        val id = request.project.id
        notifications.cancel(tag(id))
        files.launch {
            try {
                file(id).writeText(CapJson.json.encodeToString(request))
            } catch (_: IOException) {}
            StudioExportWorker.start(work, id)
        }
        return run(request, captions, followed)
    }

    private fun run(
        request: StudioExportRequest,
        captions: CaptionTrack?,
        followed: Deferred<StudioProject>? = null,
    ): StudioExportHandle {
        current.value = StudioExportState.Running(request, 0, 0f, null)
        val beginning = scope.launch {
            val project = followed?.orNull() ?: follow(request.project)
            export(request, project, captions)
        }
        begun = beginning
        return StudioExportHandle { if (begun === beginning) cancel() }
    }

    /** Null when the editor closed before it was done. */
    private suspend fun Deferred<StudioProject>.orNull(): StudioProject? {
        join()
        return if (isCancelled) null else await()
    }

    private suspend fun follow(project: StudioProject): StudioProject {
        val frames = recordedFrames(projects.screen(project.id))
        return project.hidden
            .filter { it.needsFollowing }
            .fold(project) { done, area ->
                try {
                    val found =
                        withContext(Dispatchers.Default) { HideFollowing.follow(area, frames) }
                    done.changingHidden(area.id) {
                        it.following(EditRange(area.start, area.end), found.path)
                    }
                } catch (_: IOException) {
                    done
                }
            }
    }

    private fun export(
        request: StudioExportRequest,
        project: StudioProject,
        captions: CaptionTrack?,
    ) {
        val started = SystemClock.elapsedRealtime()
        val remaining = RemainingTime()
        batch =
            startStudioBatch(
                context,
                project,
                projects.screen(project.id),
                projects.camera(project.id).takeIf { project.recording.camera != null },
                request.quality,
                request.motionBlur,
                captions,
                request.aspects.map { StudioBatchItem(it, projects.export(project, it)) },
                scope,
                onProgress = { index, fraction ->
                    val next = StudioExportState.Running(request, index, fraction, null)
                    val elapsed = (SystemClock.elapsedRealtime() - started) / 1000.0
                    val left = remaining.at(elapsed, next.whole.toDouble())
                    current.value = next.copy(remaining = left?.let { ceil(it).toLong() })
                },
                onFinished = { finished(request, it) },
            )
    }

    private fun finished(request: StudioExportRequest, result: StudioBatchResult) {
        val id = request.project.id
        batch = null
        forget(id)
        if (!projects.directory(id).isDirectory) {
            current.value = null
            return
        }
        if (watched == id) {
            current.value = StudioExportState.Finished(request, result)
            return
        }
        delivering = scope.launch {
            val delivery = (result as? StudioBatchResult.Done)?.let { deliver(request, it.files) }
            current.value = StudioExportState.Finished(request, result, delivery)
            val title = request.project.title
            when {
                result is StudioBatchResult.Failed ->
                    notifications.exportFailed(id, context.getString(result.message))
                delivery is StudioDelivery.Phone ->
                    notifications.exported(id, title, inMovies, onPhone = true)
                // The upload has a notification of its own.
                delivery is StudioDelivery.Link -> null
                else -> notifications.exported(id, title, saved = null, onPhone = false)
            }?.let { notifications.post(tag(id), it) }
        }
    }

    /** Null when the video has nowhere to go yet, or couldn't get there. */
    private suspend fun deliver(
        request: StudioExportRequest,
        made: List<File>,
    ): StudioDelivery? =
        when (request.destination) {
            ExportDestination.LINK ->
                made
                    .singleOrNull()
                    ?.let {
                        uploads.enqueue(
                            Uri.fromFile(it),
                            UploadSource.Files,
                            null,
                            copyShareLink = true,
                            title = request.project.title,
                        )
                    }
                    ?.let(StudioDelivery::Link)
            ExportDestination.PHONE ->
                withContext(Dispatchers.IO) { made.map { saveToMovies(context, it) } }
                    .also { inMovies = it.singleOrNull() }
                    .let { saved -> StudioDelivery.Phone.takeIf { null !in saved } }
            null -> null
        }

    fun cancel() {
        val running = current.value as? StudioExportState.Running
        begun?.cancel()
        batch?.cancel()
        batch = null
        delivering?.cancel()
        current.value = null
        if (running != null) {
            forget(running.request.project.id)
            StudioExportWorker.cancel(work, running.request.project.id)
        }
    }

    /**
     * Goes on with the export of [id], from its start if Android stopped the app. Says whether
     * there is one. An export that has taken the app down twice is given up.
     */
    suspend fun resume(id: String, attempts: Int): Boolean {
        if (running(id)) return true
        val request = withContext(files.coroutineContext) { read(id) } ?: return false
        val captions = withContext(Dispatchers.IO) { captions(request.project) }
        if (running(id)) return true
        if (attempts >= ATTEMPTS || current.value is StudioExportState.Running) {
            forget(id)
            notifications.post(
                tag(id),
                notifications.exportFailed(id, context.getString(R.string.export_failed)),
            )
            return false
        }
        run(request, captions)
        return true
    }

    private fun running(id: String) =
        (current.value as? StudioExportState.Running)?.request?.project?.id == id

    private fun captions(project: StudioProject): CaptionTrack? =
        project
            .takeIf { it.captions.enabled }
            ?.let { projects.speech(it.id)?.transcript?.words }
            ?.takeIf { it.isNotEmpty() }
            ?.let { CaptionTrack(it.fixedWith(project.wordFixes), project.timeline) }

    /** While its editor is on screen an export needs no notification when it ends. */
    fun watch(id: String) {
        watched = id
        notifications.cancel(tag(id))
    }

    fun unwatch(id: String) {
        if (watched == id) watched = null
    }

    /** The editor of a finished export has taken over its result. */
    fun seen() {
        if (current.value is StudioExportState.Finished) current.value = null
    }

    private fun forget(id: String) {
        files.launch { file(id).delete() }
    }

    private fun read(id: String): StudioExportRequest? =
        try {
            CapJson.json.decodeFromString<StudioExportRequest>(file(id).readText())
        } catch (_: IOException) {
            null
        } catch (_: SerializationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }

    private fun file(id: String) = File(projects.directory(id), "export.json")

    private fun tag(id: String) = "export-$id"

    private companion object {
        const val ATTEMPTS = 3
    }
}
