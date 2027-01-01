package so.cap.mobile.services

import so.cap.kit.RecorderLaunchMode

object RecorderSurfaceAvailability {
    fun modes(): List<RecorderLaunchMode> = RecorderLaunchMode.entries.filter(::available)

    fun available(mode: RecorderLaunchMode): Boolean =
        when (mode) {
            RecorderLaunchMode.INSTANT -> true
            RecorderLaunchMode.STUDIO -> present("so.cap.mobile.services.StudioRecordingService")
            RecorderLaunchMode.SCREENSHOT -> present("so.cap.mobile.services.ScreenshotService")
        }

    fun supported(mode: RecorderLaunchMode?): RecorderLaunchMode =
        mode?.takeIf(::available) ?: RecorderLaunchMode.INSTANT

    private fun present(name: String): Boolean =
        try {
            Class.forName(name, false, RecorderSurfaceAvailability::class.java.classLoader)
            true
        } catch (_: ClassNotFoundException) {
            false
        }
}
