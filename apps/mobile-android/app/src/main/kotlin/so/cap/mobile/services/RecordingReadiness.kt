package so.cap.mobile.services

import android.app.admin.DevicePolicyManager
import android.content.Context
import android.os.StatFs
import java.io.File
import so.cap.kit.RecordingSpace
import so.cap.media.VideoFormat
import so.cap.mobile.app.AppServices

object RecordingReadiness {
    fun blocker(context: Context, services: AppServices, kind: RecordingKind): RecordingBlocker? {
        if (kind != RecordingKind.STUDIO && services.vault.credentials == null) {
            return RecordingBlocker.SIGNED_OUT
        }
        if (LiveRecordings.current.value != null) return RecordingBlocker.ALREADY_RECORDING
        return obstacle(context, kind)
    }

    fun spaceLeft(context: Context, kind: RecordingKind): SpaceLeft =
        spaceLeft(context.noBackupFilesDir, forecast(kind))

    internal fun obstacle(context: Context, kind: RecordingKind): RecordingBlocker? {
        if (
            kind != RecordingKind.CAMERA &&
                context
                    .getSystemService(DevicePolicyManager::class.java)
                    .getScreenCaptureDisabled(null)
        ) {
            return RecordingBlocker.CAPTURE_NOT_ALLOWED
        }
        return RecordingBlocker.NO_SPACE.takeIf {
            spaceLeft(context, kind).seconds < RecordingSpace.MINIMUM_START_SECONDS
        }
    }

    internal fun forecast(
        kind: RecordingKind,
        bitrate: Int =
            when (kind) {
                RecordingKind.CAMERA -> VideoFormat.CAMERA_BITRATE
                RecordingKind.INSTANT -> VideoFormat.screenBitrate(1080, 1920)
                RecordingKind.STUDIO -> VideoFormat.studioBitrate(1080, 1920)
            },
    ) = RecordingSpace(bitrate)

    internal fun spaceLeft(directory: File, forecast: RecordingSpace): SpaceLeft {
        val free = freeBytes(directory)
        val seconds = forecast.secondsLeft(free)
        return SpaceLeft(free, seconds, seconds < RecordingSpace.LOW_SECONDS)
    }

    // A recording's folder can be deleted at any moment, even between looking for it and asking
    // about it, and StatFs throws when it's gone. A parent is on the same storage.
    private fun freeBytes(directory: File): Long =
        try {
            StatFs(directory.path).availableBytes
        } catch (gone: IllegalArgumentException) {
            freeBytes(directory.parentFile ?: throw gone)
        }
}
