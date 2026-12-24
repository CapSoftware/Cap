package so.cap.mobile.app

import android.app.NotificationManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.StatFs
import androidx.work.WorkManager
import androidx.work.await
import coil3.ImageLoader
import coil3.disk.DiskCache
import java.io.IOException
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment
import so.cap.kit.CredentialSnapshot
import so.cap.kit.PendingDeletions
import so.cap.kit.PendingUpload
import so.cap.kit.PendingUploads
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingUploads
import so.cap.kit.SnapshotCache
import so.cap.kit.UploadEngine
import so.cap.mobile.R
import so.cap.mobile.features.cap.PlaybackService
import so.cap.mobile.features.cap.WatchedCache
import so.cap.mobile.features.edit.EditFiles
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.screenshot.ScreenshotAhead
import so.cap.mobile.features.studio.StudioExports
import so.cap.mobile.services.CapDeletionQueue
import so.cap.mobile.services.RecorderWidgetProvider
import so.cap.mobile.services.RecordingUploadWorker
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioExportWorker
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState
import so.cap.mobile.services.TranscriptionWorker
import so.cap.mobile.services.UploadWorker
import so.cap.mobile.services.WidgetPreview
import so.cap.mobile.services.capture.CaptureCards
import so.cap.mobile.services.capture.CaptureNotices
import so.cap.mobile.services.saveRecordingInMovies

class AppVersion(val name: String, val build: Long)

class AppServices(
    private val context: Context,
    val environment: CapEnvironment,
    val imageCache: DiskCache,
    val playback: PlaybackPreferences,
    val capture: CapturePreferences,
    val speechModels: SpeechModels,
    val settings: SettingsPreferences,
) {
    val version: AppVersion =
        context.packageManager.getPackageInfo(context.packageName, 0).let {
            AppVersion(it.versionName ?: "1.0", it.longVersionCode)
        }

    val vault = CredentialVault(credentialStore(context, environment))

    val firstRun = FirstRunPreferences(context)

    val signInMemory = SignInMemory(context.noBackupFilesDir.resolve("sign-in.json"))

    private val rejectedSessions =
        Channel<CredentialSnapshot>(capacity = 4, onBufferOverflow = BufferOverflow.DROP_OLDEST)

    val unauthorized: Flow<CredentialSnapshot> = rejectedSessions.receiveAsFlow()

    // Every client is cut from this one, so a connection to Cap opened for the API also carries
    // the thumbnails and the video, and the trusted certificates are read once.
    private val http = lazy { OkHttpClient() }

    val api =
        CapApi(
            environment = environment,
            userAgent = "Cap-Android/${version.name} (${version.build})",
            credentials = { vault.credentials },
            onUnauthorized = { rejectedSessions.trySend(it) },
            http = http,
        )

    val media: OkHttpClient by lazy {
        mediaHttpClient(http.value, MediaRequestInterceptor(environment, api::mediaHeaders))
    }

    val cache = SnapshotCache(context.cacheDir.resolve("snapshots"))

    val editFiles = EditFiles(context.cacheDir)

    val uploads = UploadEngine(environment, http)

    val pendingUploads = PendingUploads(context.noBackupFilesDir.resolve("uploads"))

    private val work = lazy { WorkManager.getInstance(context) }

    val workManager by work

    val deletions =
        CapDeletionQueue(
            PendingDeletions(context.noBackupFilesDir.resolve("deletions.json")),
            workManager = { workManager },
        )

    val notifications by lazy { Notifications(context) }

    val uploadCenter = UploadCenter(this, context)

    val studioProjects =
        StudioProjects(
            context.noBackupFilesDir.resolve("studio"),
            context.cacheDir.resolve("exports"),
        )

    val studioExports: StudioExports by lazy {
        StudioExports(context, studioProjects, notifications, work, uploadCenter)
    }

    val screenshotProjects =
        ScreenshotProjects(
            context.noBackupFilesDir.resolve("screenshots"),
            context.cacheDir.resolve("exports/screenshots"),
        )

    val screenshotAhead = ScreenshotAhead(context, screenshotProjects)

    val captureCards by lazy {
        CaptureCards(context, screenshotProjects, captureNotices, settings.appearance)
    }

    val captureNotices by lazy { CaptureNotices(context, notifications, screenshotProjects) }

    val recordingUploads: RecordingUploads by lazy {
        val origin = environment.baseUrl.toHttpUrl()
        RecordingUploads(
            root = context.noBackupFilesDir.resolve("recordings/${origin.host}-${origin.port}"),
            api = api,
            engine = uploads,
            currentUserId = { vault.credentials?.userId },
            scope = CoroutineScope(SupervisorJob() + Dispatchers.IO),
        )
    }

    val outgoing: OutgoingCaps by lazy {
        OutgoingCaps(
            recordings = recordingUploads,
            imports = pendingUploads,
            jobs = { uploadCenter.jobs },
            art = notifications.art,
            online = context.online(),
            scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate),
        )
    }

    val recorderSurfaces: RecorderSurfaceCenter by lazy {
        RecorderSurfaceCenter(
                capture = capture,
                scope = CoroutineScope(SupervisorJob() + Dispatchers.Default),
                studio = StudioRecordingService.current,
                changed = { redrawWidget() },
            )
            .also(RecorderSurfaceCenter::start)
    }

    val recordingCoordinator: RecordingCoordinator by lazy {
        RecordingCoordinator(
                recordings = recordingUploads,
                api = api,
                scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate),
                clipboard = { url ->
                    context
                        .getSystemService(ClipboardManager::class.java)
                        .setPrimaryClip(
                            ClipData.newPlainText(
                                context.getString(R.string.cap_link_clip_label),
                                url,
                            )
                        )
                },
                startUploads = { RecordingUploadWorker.enqueue(context) },
                saveVideo = { title, tracks ->
                    withContext(Dispatchers.IO) {
                        saveRecordingInMovies(context, title, tracks) != null
                    }
                },
            )
            .also {
                RecordingNotices(
                        notifications,
                        capturing = ScreenRecordingService::isCapturing,
                        onScreen = context::capOnScreen,
                        resources = context.resources,
                    )
                    .follow(CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate), it)
            }
    }

    val images: ImageLoader =
        imageLoader(
            context,
            lazy {
                imageHttpClient(
                    http.value,
                    ImageRequestInterceptor(environment, headers = api::mediaHeaders),
                )
            },
            imageCache,
        )

    val storage: PhoneStorage by lazy {
        val files = context.noBackupFilesDir
        PhoneStorage(
            folders =
                PhoneStorage.Folders(
                    studio = files.resolve("studio"),
                    screenshots = files.resolve("screenshots"),
                    unsent = listOf(files.resolve("uploads"), files.resolve("recordings")),
                    speech = files.resolve("models"),
                    images = imageCache.directory.toFile(),
                    cache = context.cacheDir,
                    kept = setOf(context.cacheDir.resolve("snapshots")),
                ),
            projects = studioProjects,
            screenshots = screenshotProjects,
            unsentCount = {
                pendingUploads.records.count { it.state == PendingUpload.State.UPLOADING } +
                    recordingUploads.jobs.count { it.phase != RecordingJob.Phase.COMPLETED }
            },
            clearImages = {
                images.memoryCache?.clear()
                imageCache.clear()
            },
            freeBytes = { StatFs(files.path).availableBytes },
        )
    }

    suspend fun resumeUploads() =
        withContext(Dispatchers.IO) {
            recordingUploads.recoverInterrupted()
            RecordingUploadWorker.enqueueIfUnfinished(context, recordingUploads)
        }

    val latestCaps =
        LatestCaps(
            context,
            environment,
            api,
            cache,
            images,
            userId = { vault.credentials?.userId },
            takenHere = { capId ->
                recordingUploads.recordingOf(capId)?.let { notifications.art.latest(it) }
                    ?: notifications.art.of(capId)
            },
            wanted = { RecorderWidgetProvider.capsShown(context) },
        )

    private val widgetPreview =
        WidgetPreview(context, latestCaps) { recorderSurfaces.state.value.mode }

    private val background = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private fun redrawWidget() {
        background.launch { RecorderWidgetProvider.redraw(context, this@AppServices) }
    }

    fun leftCap() {
        background.launch {
            latestCaps.followLibrary()
            RecorderWidgetProvider.redraw(context, this@AppServices)
            widgetPreview.keepUp()
        }
    }

    // What finished while Cap was away opens by itself the next time Cap does, unless someone has
    // asked for something else since. A recording then waits in the library; a screenshot only in
    // its notice, so without one it still opens.
    fun putAwayFinished() {
        recordingCoordinator.dismissAfter()
        (StudioRecordingService.current.value as? StudioRecordingState.Saved)?.let {
            StudioRecordingService.opened(it.projectId)
        }
        (ScreenshotService.current.value as? ScreenshotState.Captured)
            ?.takeIf { RuntimeAppPermission.Notifications.granted(context) }
            ?.let { ScreenshotService.opened(it.id) }
    }

    suspend fun refreshLatestCaps() {
        latestCaps.refresh()
        RecorderWidgetProvider.redraw(context, this)
    }

    /** Builds what the first screen is about to ask for. Call it off the main thread. */
    fun prepare() {
        api.prepare()
        recordingUploads
        notifications
    }

    suspend fun discardUnfinishedRecordings() {
        withTimeoutOrNull(DISCARD_TIMEOUT) { ScreenRecordingService.discard(context) }
        withTimeoutOrNull(DISCARD_TIMEOUT) { StudioRecordingService.discard(context) }
        withContext(Dispatchers.IO) { recordingUploads.discardUnfinished() }
    }

    suspend fun removeLocalData() {
        withTimeoutOrNull(DISCARD_TIMEOUT) { ScreenRecordingService.discard(context) }
        withTimeoutOrNull(DISCARD_TIMEOUT) { StudioRecordingService.discard(context) }
        withTimeoutOrNull(DISCARD_TIMEOUT) { ScreenshotService.discard(context) }
        captureCards.dismiss()
        cache.removeAll()
        playback.forgetPositions()
        withContext(Dispatchers.Main) { studioExports.cancel() }
        workManager.cancelAllWorkByTag(StudioExportWorker.TAG)
        workManager.cancelAllWorkByTag(UploadWorker.TAG)
        workManager.cancelAllWorkByTag(TranscriptionWorker.TAG).await()
        workManager.pruneWork().await()
        withContext(Dispatchers.IO) {
            try {
                pendingUploads.removeAll()
            } catch (_: IOException) {}
            recordingUploads.discardAll()
            studioProjects.removeAll()
            screenshotProjects.removeAll()
            notifications.art.clear()
            images.memoryCache?.clear()
            imageCache.clear()
            WatchedCache.clear(context)
            SignOutFiles(
                    cache = context.cacheDir,
                    kept = context.noBackupFilesDir,
                    open = setOf(imageCache.directory.toFile(), WatchedCache.directory(context)),
                )
                .clear()
        }
        latestCaps.forget()
        widgetPreview.remove()
        redrawWidget()
        context.getSystemService(NotificationManager::class.java).cancelAll()
        context.stopService(Intent(context, PlaybackService::class.java))
    }

    private companion object {
        val DISCARD_TIMEOUT = 5.seconds
    }
}
