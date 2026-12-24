package so.cap.mobile.services

import android.content.Intent
import android.os.Bundle
import android.provider.Settings
import android.view.Surface
import androidx.activity.ComponentActivity
import androidx.core.content.ContextCompat
import androidx.core.net.toUri
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import so.cap.kit.DeepLink
import so.cap.kit.PermissionMemory
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.record.RecordMode
import so.cap.mobile.features.record.RecorderSurfaceStatus
import so.cap.mobile.features.record.SHORTEST_SCREENSHOT_DELAY
import so.cap.mobile.features.record.recorderLaunchMode

class RecorderStartActivity : ComponentActivity() {
    private val services
        get() = (application as CapApplication).services

    private val consent =
        registerForActivityResult(ScreenCaptureConsent()) { granted ->
            if (granted == null) {
                finish()
            } else {
                lifecycleScope.launch {
                    putMenuAway()
                    record(granted)
                    finish()
                }
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState != null) return
        lifecycleScope.launch {
            val mode = mode()
            when (quickStartStep(facts(mode))) {
                QuickStartStep.AskConsent ->
                    consent.launch(if (oneApp(mode)) SharedScreen.ONE_APP else SharedScreen.WHOLE)
                QuickStartStep.StartInCap -> openCap(mode, start = true)
                QuickStartStep.OpenCap -> openCap(mode, start = false)
            }
        }
    }

    // The launcher leaves its menu open behind Android's question, and it would be in the
    // recording. Going home closes it.
    private fun putMenuAway() {
        if (!intent.hasExtra(EXTRA_FROM_LAUNCHER)) return
        startActivity(
            Intent(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_HOME)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }

    private suspend fun mode(): RecorderLaunchMode {
        val requested = (intent.dataString?.let(DeepLink::parse) as? DeepLink.OpenRecorder)?.mode
        return RecorderSurfaceAvailability.supported(
            requested ?: recorderLaunchMode(services.capture.mode())
        )
    }

    private suspend fun oneApp(mode: RecorderLaunchMode) =
        mode != RecorderLaunchMode.SCREENSHOT &&
            SharedScreen.canBeOneApp &&
            services.capture.selection().oneApp

    // Android leaves the floating camera out of one app's picture; Studio keeps it in its own file.
    private suspend fun wantsCamera(mode: RecorderLaunchMode, defaults: RecordingDefaults) =
        defaults.cameraOn && !(mode == RecorderLaunchMode.INSTANT && oneApp(mode))

    private suspend fun facts(mode: RecorderLaunchMode): QuickStartFacts {
        val defaults = services.settings.recordingDefaults()
        val firstRun = services.firstRun
        return QuickStartFacts(
            mode = mode,
            ready = services.vault.credentials != null,
            busy = services.recorderSurfaces.state.value.status != RecorderSurfaceStatus.Idle,
            cameraSource = services.capture.instantMode() == RecordMode.CAMERA.name,
            wantsMicrophone = defaults.microphoneOn,
            wantsCamera = wantsCamera(mode, defaults),
            microphone = RuntimeAppPermission.Microphone.granted(this),
            camera = RuntimeAppPermission.Camera.granted(this),
            notificationsSettled =
                RuntimeAppPermission.Notifications.granted(this) ||
                    firstRun.permissionMemory(
                        RuntimeAppPermission.Notifications.manifestPermission
                    ) != PermissionMemory.Fresh,
            overlaySettled =
                Settings.canDrawOverlays(this) || services.capture.overlayDeclined.first(),
        )
    }

    private suspend fun record(consent: Intent) {
        val mode = mode()
        val defaults = services.settings.recordingDefaults()
        val overlay = Settings.canDrawOverlays(this)
        val microphone = defaults.microphoneOn && RuntimeAppPermission.Microphone.granted(this)
        val camera = wantsCamera(mode, defaults) && RuntimeAppPermission.Camera.granted(this)
        val oneApp = oneApp(mode)
        services.capture.setMode(mode.name)
        services.putAwayFinished()
        services.recordingCoordinator.start()
        when (mode) {
            RecorderLaunchMode.INSTANT ->
                ScreenRecordingService.start(
                    this,
                    consent,
                    microphone,
                    camera = camera,
                    overlay = overlay,
                    folderId = null,
                    quality = defaults.quality,
                    framesPerSecond = defaults.framesPerSecond,
                    countdownSeconds = defaults.countdownSeconds,
                    countdownSeen = overlay,
                    oneApp = oneApp,
                )
            RecorderLaunchMode.STUDIO ->
                StudioRecordingService.start(
                    this,
                    consent,
                    camera,
                    microphone,
                    statusBar(),
                    overlay = overlay,
                    quality = defaults.quality,
                    framesPerSecond = defaults.framesPerSecond,
                    countdownSeconds = defaults.countdownSeconds,
                    countdownSeen = overlay,
                    oneApp = oneApp,
                )
            RecorderLaunchMode.SCREENSHOT ->
                ScreenshotService.start(
                    this,
                    consent,
                    maxOf(defaults.countdownSeconds, SHORTEST_SCREENSHOT_DELAY),
                    statusBar(),
                )
        }
    }

    private fun statusBar() =
        AppStatusBar(
            ViewCompat.getRootWindowInsets(window.decorView)
                ?.getInsets(WindowInsetsCompat.Type.statusBars())
                ?.top ?: 0,
            ScreenInsetsProbe.isTurned(
                ContextCompat.getDisplayOrDefault(this).rotation.takeIf { it >= 0 }
                    ?: Surface.ROTATION_0
            ),
        )

    private fun openCap(mode: RecorderLaunchMode, start: Boolean) {
        val token = if (start) services.recorderSurfaces.prepareStart(mode) else null
        startActivity(
            Intent(
                    Intent.ACTION_VIEW,
                    DeepLink.recorderUrl(mode, start).toUri(),
                    this,
                    MainActivity::class.java,
                )
                .putExtra(RecorderSurfaceCenter.EXTRA_START_TOKEN, token)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        )
        finish()
    }

    private companion object {
        // Set in res/xml/shortcuts.xml.
        const val EXTRA_FROM_LAUNCHER = "so.cap.mobile.from-launcher"
    }
}
