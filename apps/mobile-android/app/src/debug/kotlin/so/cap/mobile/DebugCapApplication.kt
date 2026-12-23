package so.cap.mobile

import android.app.Activity
import android.app.Application
import android.os.Bundle
import androidx.core.content.edit
import java.io.File
import java.io.IOException
import so.cap.kit.CapEnvironment
import so.cap.media.Segment
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.VideoEndOfInput
import so.cap.media.VideoFormat
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionControl
import so.cap.mobile.services.StudioWriterFactory
import so.cap.mobile.services.StudioWriterTrack

class DebugCapApplication :
    CapApplication(),
    Application.ActivityLifecycleCallbacks,
    StudioWriterFactory,
    RuntimePermissionControl {
    @Volatile override var overlayFoldMillis: Long? = super.overlayFoldMillis

    @Volatile var deniedRuntimePermissions = emptySet<RuntimeAppPermission>()

    override fun permissionDenied(permission: RuntimeAppPermission): Boolean =
        permission in deniedRuntimePermissions

    override fun onCreate() {
        super.onCreate()
        remembered.getString(LaunchArguments.API_BASE_URL, null)?.let(::pointAt)
        registerActivityLifecycleCallbacks(this)
    }

    override fun writer(
        track: StudioWriterTrack,
        directory: File,
        video: VideoFormat,
        onFailure: (SegmentWriterException) -> Unit,
        videoEndOfInput: VideoEndOfInput,
        onSegment: (Segment) -> Unit,
        onStart: (Long) -> Unit,
    ): SegmentWriter =
        StudioWriterFactory.Default.writer(
            track,
            directory,
            video,
            onFailure,
            videoEndOfInput =
                if (
                    (track == StudioWriterTrack.SCREEN &&
                        DebugRecordingControl.holdEndOfInputStream) ||
                        (track == StudioWriterTrack.CAMERA &&
                            DebugRecordingControl.holdCameraEndOfInputStream)
                ) {
                    VideoEndOfInput.WITHHOLD
                } else {
                    videoEndOfInput
                },
            onSegment = onSegment,
            onStart = onStart,
        )

    private val remembered by lazy { getSharedPreferences("debug-launch", MODE_PRIVATE) }

    private fun pointAt(url: String) {
        CapEnvironment.parse(url, allowInsecureLocalhost = true)?.let(::pointAt)
    }

    override fun onActivityPreCreated(activity: Activity, savedInstanceState: Bundle?) {
        if (activity !is MainActivity && activity !is PatternRecorderActivity) return
        val intent = activity.intent
        intent
            .getStringExtra(LaunchArguments.API_BASE_URL)
            ?.also { url ->
                // Tiles, widgets and shortcuts can start the process without launch arguments.
                if (intent.hasExtra(LaunchArguments.REMEMBER)) {
                    remembered.edit(commit = true) {
                        putString(LaunchArguments.API_BASE_URL, url)
                    }
                }
            }
            ?.let(::pointAt)
        if (savedInstanceState != null) return
        val session =
            intent.getStringExtra(LaunchArguments.DEBUG_SESSION)?.let {
                LaunchArguments.session(it, services.environment)
            } ?: return
        try {
            services.vault.replace(session)
            services.firstRun.setCompleted(true)
        } catch (_: IOException) {}
    }

    override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) {}

    override fun onActivityStarted(activity: Activity) {}

    override fun onActivityResumed(activity: Activity) {}

    override fun onActivityPaused(activity: Activity) {}

    override fun onActivityStopped(activity: Activity) {}

    override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) {}

    override fun onActivityDestroyed(activity: Activity) {}
}
