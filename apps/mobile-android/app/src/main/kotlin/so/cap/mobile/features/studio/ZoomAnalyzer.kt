package so.cap.mobile.features.studio

import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.CapInPicture
import so.cap.kit.LumaFrame
import so.cap.kit.ZoomDetector
import so.cap.kit.ZoomSegment

suspend fun findZooms(
    screen: File,
    duration: Double,
    cap: CapInPicture = CapInPicture(),
    report: (Float) -> Unit,
): List<ZoomSegment> =
    findZooms(duration, report, cap) { emit ->
        withContext(Dispatchers.Default) {
            readLuma(screen, SAMPLE_WIDTH, interval = SAMPLE_INTERVAL) {
                emit(it)
                true
            }
        }
    }

suspend fun findZooms(
    duration: Double,
    report: (Float) -> Unit,
    cap: CapInPicture = CapInPicture(),
    frames: suspend (emit: (LumaFrame) -> Unit) -> Unit,
): List<ZoomSegment> {
    val detector = ZoomDetector(cap, duration)
    frames { frame ->
        detector.add(frame)
        report((frame.time / duration).toFloat().coerceIn(0f, 1f))
    }
    report(1f)
    return detector.suggestions(duration)
}

private const val SAMPLE_WIDTH = 180
private const val SAMPLE_INTERVAL = 0.2
