package so.cap.mobile.app

import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.launch
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.features.record.ActiveCapture
import so.cap.mobile.features.record.RecordPhase
import so.cap.mobile.features.record.RecorderStart
import so.cap.mobile.features.record.RecorderSurfaceState
import so.cap.mobile.features.record.RecorderSurfaceStatus
import so.cap.mobile.features.record.activeCapture
import so.cap.mobile.features.record.recorderLaunchMode
import so.cap.mobile.features.record.recorderSurfaceState
import so.cap.mobile.features.record.refreshElapsed
import so.cap.mobile.features.record.timedActiveCapture
import so.cap.mobile.services.RecorderSurfaceAvailability
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingState

class RecorderSurfaceCenter(
    private val capture: CapturePreferences,
    private val scope: CoroutineScope,
    private val now: () -> Long = System::currentTimeMillis,
    private val screen: Flow<Any?> = ScreenRecordingService.current,
    private val studio: Flow<Any?> = flowOf(null),
    private val changed: (RecorderSurfaceState) -> Unit = {},
) {
    private val camera = MutableStateFlow<ActiveCapture?>(null)
    private val current =
        MutableStateFlow(
            RecorderSurfaceState(
                RecorderSurfaceStatus.Idle,
                RecorderLaunchMode.INSTANT,
                active = null,
            )
        )

    val state: StateFlow<RecorderSurfaceState> = current.asStateFlow()

    private val pendingStarts = mutableMapOf<String, PendingStart>()

    @Synchronized
    fun prepareStart(mode: RecorderLaunchMode?): String {
        val time = now()
        pendingStarts.values.removeAll { !it.validAt(time) }
        val token = UUID.randomUUID().toString()
        pendingStarts[token] = PendingStart(mode, time)
        return token
    }

    @Synchronized
    fun claimStart(token: String?, mode: RecorderLaunchMode?): Boolean {
        if (token == null) return false
        val pending = pendingStarts.remove(token) ?: return false
        return pending.mode == mode && pending.validAt(now())
    }

    private var started = false

    fun start() {
        if (started) return
        started = true
        scope.launch {
            combine(screen, studio, camera, capture.selectionUpdates) {
                    screenState,
                    studioState,
                    cameraState,
                    selection ->
                    val nowMillis = now()
                    val storedMode =
                        recorderLaunchMode(selection.mode)
                            ?.takeIf(RecorderSurfaceAvailability::available)
                            ?.name
                    recorderSurfaceState(
                        listOf(
                            timedActiveCapture(screenState, RecorderLaunchMode.INSTANT, nowMillis),
                            timedActiveCapture(studioState, RecorderLaunchMode.STUDIO, nowMillis),
                            cameraState?.refreshElapsed(nowMillis),
                        ),
                        storedMode,
                        start =
                            when {
                                screenState is ScreenRecordingState.Counting ->
                                    RecorderStart(
                                        RecorderLaunchMode.INSTANT,
                                        screenState.recordingAt,
                                        screenState.floats,
                                    )
                                studioState is StudioRecordingState.Counting ->
                                    RecorderStart(
                                        RecorderLaunchMode.STUDIO,
                                        studioState.recordingAt,
                                        studioState.floats,
                                    )
                                else -> null
                            },
                    )
                }
                .collectLatest { state ->
                    current.value = state
                    changed(state)
                    val start = state.start ?: return@collectLatest
                    while (start.secondsLeft(now()) != null) {
                        delay(start.untilNextSecond(now()))
                        changed(state)
                    }
                }
        }
    }

    fun publishCamera(phase: RecordPhase?) {
        camera.value = phase?.activeCapture(now())
    }

    private data class PendingStart(val mode: RecorderLaunchMode?, val createdAt: Long) {
        fun validAt(time: Long) = time - createdAt in 0 until START_WINDOW_MILLIS
    }

    companion object {
        private const val START_WINDOW_MILLIS = 60_000L
        const val EXTRA_START_TOKEN = "so.cap.mobile.extra.RECORDER_START_TOKEN"
    }
}
