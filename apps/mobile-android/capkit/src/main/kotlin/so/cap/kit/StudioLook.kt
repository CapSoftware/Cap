package so.cap.kit

/** A finished look to start from: background, spacing and frame together. */
enum class StudioLook(val background: BackgroundConfiguration) {
    SKY(BackgroundConfiguration()),
    PHONE(
        BackgroundConfiguration(
            source = BackgroundSource.Wallpaper("blue/3"),
            padding = 10.0,
            shadow = 60.0,
            device = DeviceStyle(frame = true),
        )
    ),
    PAPER(
        BackgroundConfiguration(
            source = Studio.PAPER_WALLPAPER,
            padding = 9.0,
            rounding = 10.0,
            shadow = 22.0,
            device = DeviceStyle(line = true),
        )
    ),
    DUSK(BackgroundConfiguration(source = Studio.DUSK_WALLPAPER, padding = 12.0, rounding = 14.0)),
    NIGHT(
        BackgroundConfiguration(
            source = BackgroundSource.Wallpaper("dark/2"),
            padding = 10.0,
            shadow = 70.0,
            device = DeviceStyle(frame = true),
        )
    ),
    PLAIN(
        BackgroundConfiguration(
            source = BackgroundSource.None,
            padding = 0.0,
            rounding = 0.0,
            shadow = 0.0,
        )
    );

    /** This look on [current], which keeps the choices that are about the recording itself. */
    fun on(current: BackgroundConfiguration): BackgroundConfiguration =
        background.copy(
            device =
                background.device.copy(
                    cleanStatusBar = current.device.cleanStatusBar,
                    punchHole = current.device.punchHole,
                )
        )

    companion object {
        fun of(background: BackgroundConfiguration): StudioLook? = entries.firstOrNull {
            it.on(background) == background
        }
    }
}
