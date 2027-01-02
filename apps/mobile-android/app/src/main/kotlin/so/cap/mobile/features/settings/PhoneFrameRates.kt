package so.cap.mobile.features.settings

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.app.RecordingDefaults

// Asking the encoders is slow and the answer never changes, so Settings asks once, before Recording
// opens.
internal object PhoneFrameRates {
    private val known = MutableStateFlow<Map<Int, Int?>?>(null)

    val byQuality: StateFlow<Map<Int, Int?>?> = known.asStateFlow()

    suspend fun load() {
        if (known.value != null) return
        known.value =
            withContext(Dispatchers.Default) {
                RecordingDefaults.QUALITIES.associateWith { quality ->
                    VideoEncoderCapabilities.bestFrameRate(
                        width = quality,
                        height = quality * 16 / 9,
                        framesPerSecond = RecordingDefaults.FRAME_RATES.max(),
                    )
                }
            }
    }
}
