package so.cap.mobile.services

import android.content.Context
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.media.CameraCapture.Facing

/**
 * Which camera is in the bubble. The home screen, the recording overlay and Studio all open this
 * one, so what someone sees before recording is what gets recorded. It starts at the front each
 * time Cap does.
 */
object BubbleCamera {
    private val chosen = MutableStateFlow(Facing.FRONT)

    val facing: StateFlow<Facing> = chosen.asStateFlow()

    fun flip() {
        chosen.value = if (chosen.value == Facing.FRONT) Facing.BACK else Facing.FRONT
    }

    fun available(context: Context): Facing {
        val wanted = chosen.value
        val other = if (wanted == Facing.FRONT) Facing.BACK else Facing.FRONT
        return if (context.has(wanted)) wanted else other
    }

    private fun Context.has(facing: Facing): Boolean {
        val lens =
            if (facing == Facing.FRONT) CameraCharacteristics.LENS_FACING_FRONT
            else CameraCharacteristics.LENS_FACING_BACK
        val manager = getSystemService(CameraManager::class.java)
        return try {
            manager.cameraIdList.any {
                manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == lens
            }
        } catch (_: CameraAccessException) {
            false
        }
    }
}
