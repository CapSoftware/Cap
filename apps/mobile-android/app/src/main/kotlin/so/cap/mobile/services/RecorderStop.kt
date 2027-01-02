package so.cap.mobile.services

import android.app.PendingIntent
import android.content.Context
import so.cap.kit.RecorderLaunchMode

internal fun stopFromSurface(context: Context, mode: RecorderLaunchMode): PendingIntent? =
    when {
        mode == RecorderLaunchMode.STUDIO -> StudioRecordingService.stopFromNotification(context)
        ScreenRecordingService.isCapturing() -> ScreenRecordingService.stopFromNotification(context)
        else -> null
    }

internal fun pauseFromSurface(context: Context, mode: RecorderLaunchMode): PendingIntent? =
    when {
        mode == RecorderLaunchMode.STUDIO ->
            StudioRecordingService.togglePauseFromNotification(context)
        ScreenRecordingService.isCapturing() ->
            ScreenRecordingService.togglePauseFromNotification(context)
        else -> null
    }
