package so.cap.mobile.app

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.text.format.DateUtils
import androidx.core.net.toUri
import kotlin.math.roundToInt
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapId
import so.cap.kit.DeepLink
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.screenshot.ScreenshotDoorActivity
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.UploadActions

/** A recording that didn't upload, and whether asking again can help. */
class FailedRecording(val jobId: String, val canRetry: Boolean)

class Notifications(
    private val context: Context,
    val art: NoticeArt = NoticeArt(context.cacheDir.resolve("notices")),
) {
    private val manager = context.getSystemService(NotificationManager::class.java)

    @Volatile
    var upload: Notification? = null
        private set

    init {
        manager.createNotificationChannel(
            NotificationChannel(
                UPLOADS,
                context.getString(R.string.notification_channel_uploads),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
        manager.createNotificationChannel(
            NotificationChannel(
                RECORDING,
                context.getString(R.string.notification_channel_recording),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
        manager.createNotificationChannel(
            NotificationChannel(
                    CAPTURES,
                    context.getString(R.string.notification_channel_captures),
                    NotificationManager.IMPORTANCE_HIGH,
                )
                .apply { setSound(null, null) }
        )
        manager.createNotificationChannel(
            NotificationChannel(
                TRANSCRIPTION,
                context.getString(R.string.notification_channel_transcription),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
        manager.createNotificationChannel(
            NotificationChannel(
                EXPORTS,
                context.getString(R.string.notification_channel_exports),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
        manager.createNotificationChannel(
            NotificationChannel(
                    PROBLEMS,
                    context.getString(R.string.notification_channel_problems),
                    NotificationManager.IMPORTANCE_DEFAULT,
                )
                .apply {
                    description = context.getString(R.string.notification_channel_problems_detail)
                }
        )
    }

    fun transcribing(percent: Int?, timeLeft: String?, cancel: PendingIntent): Notification =
        builder(TRANSCRIPTION, context.getString(R.string.captions_notification_title), null)
            .setSmallIcon(CapIcons.Captions)
            .setContentText(timeLeft)
            .setOngoing(true)
            .setGroup(LIVE)
            .setProgress(100, percent ?: 0, percent == null)
            .addAction(
                Notification.Action.Builder(
                        null as Icon?,
                        context.getString(R.string.captions_cancel),
                        cancel,
                    )
                    .build()
            )
            .build()

    fun exporting(percent: Int, timeLeft: String, cancel: PendingIntent): Notification =
        builder(EXPORTS, context.getString(R.string.export_notification_title), null)
            .setSmallIcon(CapIcons.Download)
            .setContentText(timeLeft)
            .setOngoing(true)
            .setGroup(LIVE)
            .setProgress(100, percent, percent == 0)
            .addAction(
                Notification.Action.Builder(
                        null as Icon?,
                        context.getString(R.string.export_stop),
                        cancel,
                    )
                    .build()
            )
            .also {
                if (
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA &&
                        Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1
                ) {
                    it.setRequestPromotedOngoing(true).setShortCriticalText("$percent%")
                }
            }
            .build()

    /** Opens the video that was [saved], or the recording it was made from. */
    fun exported(projectId: String, title: String, saved: Uri?, onPhone: Boolean): Notification {
        val line = context.getString(if (onPhone) R.string.export_saved else R.string.export_ready)
        val name = title.ifEmpty { context.getString(R.string.studio_recording_name) }
        return builder(EXPORTS, name, null)
            .setContentIntent(saved?.let(::watch) ?: openStudio(projectId))
            .setSmallIcon(CapIcons.CheckCircle)
            .setContentText(line)
            .setPublicVersion(discreet(EXPORTS, line))
            .setAutoCancel(true)
            .ready()
            .build()
    }

    private fun watch(video: Uri): PendingIntent =
        PendingIntent.getActivity(
            context,
            0,
            Intent(Intent.ACTION_VIEW)
                .setDataAndType(video, "video/mp4")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION),
            PendingIntent.FLAG_IMMUTABLE,
        )

    private fun openStudio(projectId: String): PendingIntent =
        PendingIntent.getActivity(
            context,
            projectId.hashCode(),
            studioIntent(context, projectId),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    fun exportFailed(projectId: String, message: String): Notification =
        builder(EXPORTS, context.getString(R.string.export_stopped), null)
            .setContentIntent(openStudio(projectId))
            .setSmallIcon(CapIcons.Error)
            .setContentText(message)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setStyle(Notification.BigTextStyle().bigText(message))
            .setAutoCancel(true)
            .build()

    fun recording(
        startedAtMillis: Long,
        withCamera: Boolean,
        stopping: Boolean,
        studio: Boolean = false,
        paused: Boolean = false,
        pausedAtMillis: Long? = null,
        refused: Boolean = false,
    ): Notification =
        builder(
                RECORDING,
                RecordingCopy.title(withCamera, stopping),
                link = null,
            )
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    0,
                    Intent(
                            Intent.ACTION_VIEW,
                            DeepLink.recorderUrl(mode = null, start = false).toUri(),
                            context,
                            MainActivity::class.java,
                        )
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP),
                    PendingIntent.FLAG_IMMUTABLE,
                )
            )
            .setGroup(LIVE)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentText(
                RecordingCopy.detail(
                    stopping,
                    studio,
                    paused,
                    pausedAtMillis?.let {
                        DateUtils.formatElapsedTime((it - startedAtMillis) / 1000)
                    },
                    refused,
                )
            )
            .setOngoing(true)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setCategory(
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    Notification.CATEGORY_STOPWATCH
                } else {
                    Notification.CATEGORY_SERVICE
                }
            )
            .setShowWhen(!paused && !stopping)
            .setWhen(startedAtMillis)
            .setUsesChronometer(!paused && !stopping)
            .also {
                if (!stopping) {
                    it.addAction(
                        Notification.Action.Builder(
                                Icon.createWithResource(
                                    context,
                                    if (paused) CapIcons.Play else CapIcons.Pause,
                                ),
                                context.getString(
                                    if (paused) R.string.notice_resume else R.string.notice_pause
                                ),
                                if (studio)
                                    StudioRecordingService.togglePauseFromNotification(context)
                                else ScreenRecordingService.togglePauseFromNotification(context),
                            )
                            .build()
                    )
                    it.addAction(
                        Notification.Action.Builder(
                                Icon.createWithResource(context, CapIcons.Stop),
                                context.getString(R.string.notice_stop),
                                if (studio) StudioRecordingService.stopFromNotification(context)
                                else ScreenRecordingService.stopFromNotification(context),
                            )
                            .build()
                    )
                }
            }
            .keptOnTop()
            .build()

    // Behind older notices Android folds a running recording shut, with Pause and Stop inside. It
    // keeps promoted notices open at the top, and before Android 16 coloured ones.
    private fun Notification.Builder.keptOnTop(): Notification.Builder =
        when {
            Build.VERSION.SDK_INT < Build.VERSION_CODES.BAKLAVA ->
                setColor(context.getColor(R.color.notice_live)).setColorized(true)
            Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1 ->
                setRequestPromotedOngoing(true)
            else -> this
        }

    /** Comes up over other apps by itself when nothing else on the screen counts down. */
    fun recordingCountdown(
        recordingAtMillis: Long,
        cancel: PendingIntent,
        seen: Boolean,
    ): Notification =
        builder(
                if (seen) RECORDING else CAPTURES,
                context.getString(R.string.screen_recording_countdown),
                null,
            )
            .setGroup(LIVE)
            .setSmallIcon(CapIcons.Clock)
            .setContentText(context.getString(R.string.screen_recording_countdown_detail))
            .setOngoing(true)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setShowWhen(true)
            .setWhen(recordingAtMillis)
            .setUsesChronometer(true)
            .setChronometerCountDown(true)
            .addAction(action(R.string.action_cancel, cancel))
            .keptOnTop()
            .build()

    /** Drops down over other apps when it is [loud]. */
    fun studioSaved(
        projectId: String,
        name: String,
        picture: Bitmap?,
        loud: Boolean,
        ending: String? = null,
    ): Notification {
        val channel = if (loud) CAPTURES else RECORDING
        val detail = ending ?: context.getString(R.string.studio_recording_saved)
        val studio = context.getString(R.string.studio_recording_name)
        return builder(channel, name.ifEmpty { studio }, null)
            .setContentIntent(openStudio(projectId))
            .setSmallIcon(CapIcons.CheckCircle)
            .setContentText(detail)
            .setPublicVersion(discreet(channel, studio, detail))
            .setOnlyAlertOnce(!loud)
            .setAutoCancel(true)
            .illustrated(picture, whole = ending == null)
            .also {
                if (ending == null) it.ready()
                else it.setStyle(Notification.BigTextStyle().bigText(ending))
            }
            .build()
    }

    /** For the picture itself the icon goes, and what is left of its place comes last. */
    fun screenshotCountdown(
        captureAtMillis: Long,
        cancel: PendingIntent,
        iconShows: Boolean,
    ): Notification =
        builder(RECORDING, context.getString(R.string.screenshot_counting), null)
            .setGroup(LIVE)
            .setSmallIcon(if (iconShows) CapIcons.Timer else R.drawable.ic_blank)
            .setContentText(context.getString(R.string.screenshot_counting_detail))
            .setOngoing(true)
            .setShowWhen(iconShows)
            .setWhen(
                if (iconShows) captureAtMillis else captureAtMillis - OLDEST.inWholeMilliseconds
            )
            .setUsesChronometer(iconShows)
            .setChronometerCountDown(iconShows)
            .addAction(action(R.string.action_cancel, cancel))
            .build()

    fun screenshotReady(id: String): Notification =
        builder(RECORDING, context.getString(R.string.screenshot_ready), null)
            // Folded in with finished uploads, a tap would only unfold them.
            .setGroup(SCREENSHOTS)
            .setSmallIcon(CapIcons.CheckCircle)
            .setContentText(context.getString(R.string.screenshot_ready_detail))
            .setPublicVersion(discreet(RECORDING, context.getString(R.string.screenshot_ready)))
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    0,
                    ScreenshotDoorActivity.intent(context, id),
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                )
            )
            .setAutoCancel(true)
            .illustrated(art.of(id))
            .setTimeoutAfter(SCREENSHOT_TIMEOUT.inWholeMilliseconds)
            .build()

    fun recordingFailed(message: String): Notification =
        builder(PROBLEMS, message, null)
            .setSmallIcon(CapIcons.Error)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setAutoCancel(true)
            .build()

    fun upload(
        title: String,
        kind: LiveKind,
        state: LiveState,
        stale: Boolean,
        failed: FailedRecording? = null,
        ending: String? = null,
        retry: String? = null,
    ): Notification = uploadBuilder(title, kind, state, stale, failed, ending, retry).build()

    internal fun temporaryPreparation(title: String, kind: LiveKind): Notification =
        uploadBuilder(title, kind, LiveState(LivePhase.Preparing), stale = false)
            .setTimeoutAfter(PREPARATION_TIMEOUT.inWholeMilliseconds)
            .build()

    private fun uploadBuilder(
        title: String,
        kind: LiveKind,
        state: LiveState,
        stale: Boolean,
        failed: FailedRecording? = null,
        ending: String? = null,
        retry: String? = null,
    ): Notification.Builder {
        val line = LiveCopy.line(kind, state, stale)
        val done = state.phase == LivePhase.Done
        val channel =
            if (state.phase == LivePhase.Failed || (done && ending != null)) PROBLEMS else UPLOADS
        val icon =
            when (state.phase) {
                LivePhase.Done -> CapIcons.CheckCircle
                LivePhase.Failed -> CapIcons.Error
                else -> CapIcons.Upload
            }
        val name = title.ifEmpty { context.getString(R.string.app_name) }
        val builder =
            builder(
                    channel,
                    name,
                    state.capId?.let(CapId::parse)?.let(::capLink),
                )
                .setSmallIcon(icon)
                .setContentText(
                    if (ending == null || state.phase == LivePhase.Failed) line else ending
                )
                .setCategory(
                    if (state.isActive) Notification.CATEGORY_PROGRESS
                    else Notification.CATEGORY_STATUS
                )
                .setPublicVersion(
                    builder(channel, context.getString(R.string.app_name), null)
                        .setSmallIcon(icon)
                        .setContentText(line)
                        .build()
                )
        if (done && ending == null) builder.ready()
        if (ending != null) {
            val whole = if (done) ending else "$line\n$ending"
            builder.setStyle(Notification.BigTextStyle().bigText(whole))
        }
        val capId = state.capId
        val link = state.shareUrl
        when {
            state.isActive -> {
                if (capId != null && link != null) {
                    builder.addAction(
                        action(
                            R.string.cap_action_share,
                            UploadActions.share(context, capId, link),
                        )
                    )
                }
                if (capId != null && kind != LiveKind.Loom) {
                    builder.addAction(
                        action(
                            R.string.action_cancel_upload,
                            UploadActions.cancelUpload(context, capId),
                            unlock = true,
                        )
                    )
                }
                showProgress(builder, state)
            }
            state.phase == LivePhase.Done -> {
                if (capId != null && link != null) {
                    builder.addAction(
                        action(
                            R.string.cap_action_share,
                            UploadActions.share(context, capId, link),
                        )
                    )
                    if (!state.linkCopied) {
                        builder.addAction(
                            action(
                                R.string.notice_copy_link,
                                UploadActions.copyLink(context, capId, name, link, kind),
                            )
                        )
                    }
                }
                builder
                    .setAutoCancel(true)
                    .illustrated(state.artKey?.let(art::of), whole = ending == null)
                    .setTimeoutAfter(READY_TIMEOUT.inWholeMilliseconds)
            }
            else -> {
                if (failed != null) builder.setContentIntent(review(failed.jobId))
                if (failed?.canRetry == true) {
                    builder.addAction(
                        action(
                            R.string.notice_try_again,
                            UploadActions.retryRecording(context, failed.jobId, capId),
                        )
                    )
                }
                if (retry != null) {
                    builder.addAction(
                        action(R.string.notice_try_again, UploadActions.retryUpload(context, retry))
                    )
                }
                builder
                    .setStyle(Notification.BigTextStyle().bigText(line))
                    .setAutoCancel(true)
                    .setTimeoutAfter(FAILED_TIMEOUT.inWholeMilliseconds)
            }
        }
        return builder
    }

    private fun showProgress(builder: Notification.Builder, state: LiveState) {
        val determinate = state.phase == LivePhase.Uploading || state.phase == LivePhase.Importing
        val waiting = state.phase == LivePhase.Waiting
        builder.setOngoing(true).setGroup(LIVE)
        state.artKey?.let(art::of)?.let { builder.setLargeIcon(it.top(1f)) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.BAKLAVA) {
            if (!waiting) builder.setProgress(100, state.percent, !determinate)
            return
        }
        if (waiting) return
        builder.setStyle(
            Notification.ProgressStyle()
                .addProgressSegment(
                    Notification.ProgressStyle.Segment(100)
                        .setColor(context.getColor(R.color.widget_primary))
                )
                .setProgressIndeterminate(!determinate)
                .setProgress(state.percent)
        )
        if (Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1) {
            builder.setRequestPromotedOngoing(true)
        }
        if (determinate) {
            builder.setShortCriticalText(context.getString(R.string.notice_percent, state.percent))
        }
    }

    private fun action(
        label: Int,
        intent: PendingIntent,
        unlock: Boolean = false,
    ): Notification.Action =
        Notification.Action.Builder(null as Icon?, context.getString(label), intent)
            .also {
                if (unlock && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    it.setAuthenticationRequired(true)
                }
            }
            .build()

    private fun Notification.Builder.illustrated(
        picture: Bitmap?,
        whole: Boolean = true,
    ): Notification.Builder {
        if (picture == null) return this
        // Opened up, a notice shows either a picture or all of its words.
        if (!whole) return setLargeIcon(picture.top(1f))
        return setLargeIcon(picture.top(1f))
            .setStyle(
                Notification.BigPictureStyle()
                    .bigPicture(picture.top(2f))
                    .bigLargeIcon(null as Bitmap?)
            )
    }

    internal fun isPosted(tag: String): Boolean = isPosted(tag, ID)

    internal fun isPosted(id: Int): Boolean = isPosted(null, id)

    private fun isPosted(tag: String?, id: Int): Boolean =
        manager.activeNotifications.any { it.id == id && it.tag == tag }

    fun post(tag: String, notification: Notification) = post(tag, ID, notification)

    fun post(id: Int, notification: Notification) {
        if (id == CAPTURE) upload = notification.takeIf { it.channelId == UPLOADS }
        post(null, id, notification)
    }

    private data class Key(val tag: String?, val id: Int)

    private fun post(tag: String?, id: Int, notification: Notification) {
        if (!canPost) return
        val key = Key(tag, id)
        if (notification.group != FINISHED) return notify(key, notification)
        val together = finished().keys.any { it != key }
        notify(key, if (together) notification.folded() else notification.regrouped(ALONE))
        gatherSoon()
    }

    private fun notify(key: Key, notification: Notification) =
        manager.notify(key.tag, key.id, notification)

    fun cancel(tag: String) {
        manager.cancel(tag, ID)
        gatherSoon()
    }

    fun cancel(id: Int) {
        if (id == CAPTURE) upload = null
        manager.cancel(id)
        gatherSoon()
    }

    private fun finished(): Map<Key, Notification> =
        manager.activeNotifications
            .filter { it.id != SUMMARY && it.notification.group in setOf(FINISHED, ALONE) }
            .sortedBy { it.notification.`when` }
            .associate { Key(it.tag, it.id) to it.notification }

    private val gatherer = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var gathering: Job? = null

    // Android lists a notice only some time after it was told about it, and drops updates when an
    // app sends many at once. So this waits for the list, and looks again until it is as it should.
    @Synchronized
    private fun gatherSoon() {
        gathering?.cancel()
        gathering = gatherer.launch {
            for (attempt in 1..GATHER_ATTEMPTS) {
                delay(GATHER_AFTER * attempt)
                if (gather()) break
            }
        }
    }

    /** Whether there was nothing left to change. */
    private fun gather(): Boolean {
        val finished = finished()
        val together = finished.size > 1
        val wrong = finished.filterValues { it.group != if (together) FINISHED else ALONE }
        for ((key, there) in wrong) {
            notify(key, if (together) there.folded() else there.unfolded())
        }
        // Taking the line above them away takes everything below it along.
        if (!together && wrong.isNotEmpty()) return false
        return sumUp(finished.values) && wrong.isEmpty()
    }

    private val Notification.isReady: Boolean
        get() = extras.getBoolean(READY)

    private fun Notification.Builder.ready(): Notification.Builder =
        addExtras(Bundle().apply { putBoolean(READY, true) })

    // Folded together, each is one line with its name and its words. The line above already says
    // that they are ready, so the words wait in the heading until someone unfolds them.
    private fun Notification.folded(): Notification {
        if (!isReady) return regrouped(FINISHED)
        return Notification.Builder.recoverBuilder(context, this)
            .setSubText(extras.getCharSequence(Notification.EXTRA_TEXT))
            .setContentText(null)
            .setGroup(FINISHED)
            .build()
    }

    private fun Notification.unfolded(): Notification {
        if (!isReady) return regrouped(ALONE)
        return Notification.Builder.recoverBuilder(context, this)
            .setContentText(extras.getCharSequence(Notification.EXTRA_SUB_TEXT))
            .setSubText(null)
            .setGroup(ALONE)
            .build()
    }

    private fun Notification.regrouped(group: String): Notification =
        Notification.Builder.recoverBuilder(context, this).setGroup(group).build()

    // Left to itself Android bundles these under a row that says nothing but Cap, and while the
    // screen is recorded it hides everything a notice doesn't call public.
    private fun sumUp(finished: Collection<Notification>): Boolean {
        val there = manager.activeNotifications.find { it.id == SUMMARY }?.notification
        if (finished.size < 2) {
            manager.cancel(SUMMARY)
            return there == null
        }
        val count = finished.size
        val ready = finished.all { it.isReady }
        val title =
            context.resources.getQuantityString(
                if (ready) R.plurals.notice_caps_ready else R.plurals.notice_updates,
                count,
                count,
            )
        val names =
            finished
                .reversed()
                .mapNotNull { it.extras.getCharSequence(Notification.EXTRA_TITLE) }
                .joinToString()
        if (
            there?.extras?.getString(Notification.EXTRA_TITLE) == title &&
                there.extras.getString(Notification.EXTRA_TEXT) == names
        ) {
            return true
        }
        val summary =
            builder(UPLOADS, title, null)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentText(names)
                .setSubText(title)
                .setPublicVersion(discreet(UPLOADS, title))
                .setGroupSummary(true)
                .setAutoCancel(true)
        // Android takes the others down when their time is up, and would leave this one behind.
        if (finished.all { it.timeoutAfter > 0 }) {
            summary.setTimeoutAfter(finished.maxOf { it.timeoutAfter })
        }
        manager.notify(SUMMARY, summary.build())
        return false
    }

    /** What others may read on a locked phone, or in a recording of its screen. */
    internal fun discreet(channel: String, title: String, detail: String? = null): Notification =
        builder(channel, title, null)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentText(detail)
            .build()

    private val canPost: Boolean
        get() =
            Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                    PackageManager.PERMISSION_GRANTED

    private fun builder(channel: String, title: String, link: String?): Notification.Builder =
        Notification.Builder(context, channel)
            .setContentTitle(title)
            .setGroup(FINISHED)
            .setColor(context.getColor(R.color.widget_primary))
            .setOnlyAlertOnce(true)
            .setContentIntent(
                if (link != null) {
                    open(link)
                } else {
                    context.packageManager.getLaunchIntentForPackage(context.packageName)?.let {
                        PendingIntent.getActivity(context, 0, it, PendingIntent.FLAG_IMMUTABLE)
                    }
                }
            )

    private fun review(jobId: String): PendingIntent =
        PendingIntent.getActivity(
            context,
            0,
            Intent(context, MainActivity::class.java)
                .setAction(MainActivity.OPEN_RECORDING)
                .setIdentifier(jobId)
                .putExtra(MainActivity.OPEN_RECORDING, jobId),
            PendingIntent.FLAG_IMMUTABLE,
        )

    private fun open(link: String): PendingIntent =
        PendingIntent.getActivity(
            context,
            0,
            Intent(Intent.ACTION_VIEW, link.toUri(), context, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )

    companion object {
        const val CAPTURE = 3

        // Android bundles ungrouped notices, and Pause and Stop would fold away under old uploads.
        internal const val LIVE = "live"
        const val SCREENSHOTS = "screenshots"
        internal const val FINISHED = "finished"
        private const val ALONE = "alone"
        private const val READY = "so.cap.mobile.ready"
        internal const val SUMMARY = 10

        const val UPLOADS = "uploads"
        const val RECORDING = "recording"
        const val TRANSCRIPTION = "transcription"
        const val EXPORTS = "exports"
        const val CAPTURES = "captures"
        private const val PROBLEMS = "problems"
        private const val ID = 1
        private const val GATHER_ATTEMPTS = 8
        private val GATHER_AFTER = 300.milliseconds
        private val READY_TIMEOUT = 60.minutes

        // The notice is the only way back to a screenshot that was never shared.
        private val SCREENSHOT_TIMEOUT = 1.days
        // Last in the status bar, but not from 1970: Android 17 ignores a notice that old.
        private val OLDEST = 1.days
        private val FAILED_TIMEOUT = 24.hours

        fun uploadId(capId: String): Int = capId.hashCode()
    }
}

fun studioIntent(context: Context, projectId: String): Intent =
    Intent(context, MainActivity::class.java)
        .setAction(MainActivity.OPEN_STUDIO)
        .putExtra(MainActivity.OPEN_STUDIO, projectId)

internal fun Bitmap.top(shape: Float): Bitmap {
    val most = (width / shape).roundToInt()
    return if (height <= most) this else Bitmap.createBitmap(this, 0, 0, width, most)
}
