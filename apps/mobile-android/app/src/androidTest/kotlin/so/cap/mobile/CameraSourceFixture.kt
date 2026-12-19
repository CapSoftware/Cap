package so.cap.mobile

import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import so.cap.mobile.features.record.RecordMode

internal fun CapApplication.preselectCameraSource() {
    val capture = services.capture
    capture.setInstantMode(RecordMode.CAMERA.name)
    runBlocking {
        withTimeout(5_000) {
            capture.selectionUpdates.first { it.instantMode == RecordMode.CAMERA.name }
        }
    }
}
