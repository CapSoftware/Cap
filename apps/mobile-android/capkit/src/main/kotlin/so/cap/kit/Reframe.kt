package so.cap.kit

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
enum class SocialAspect(val aspectRatio: AspectRatio, val label: String) {
    @SerialName("vertical") VERTICAL(AspectRatio.VERTICAL, "9x16"),
    @SerialName("square") SQUARE(AspectRatio.SQUARE, "1x1"),
    @SerialName("wide") WIDE(AspectRatio.WIDE, "16x9"),
}

@Serializable
data class ReframeOverride(
    val padding: Double? = null,
    val cameraPosition: CameraPosition? = null,
    val cameraSize: Double? = null,
)

object Reframe {
    const val CORNER_CAMERA_SIZE = 24.0

    fun preset(project: StudioProject, aspect: SocialAspect): ReframeOverride {
        val screen = project.recording.screen
        val portrait = screen.height > screen.width
        val camera = project.camera
        val position =
            when (aspect) {
                SocialAspect.VERTICAL ->
                    if (portrait) camera.position
                    else CameraPosition(CameraXPosition.CENTER, CameraYPosition.BOTTOM)
                SocialAspect.SQUARE -> camera.position.copy(x = camera.position.x.corner())
                SocialAspect.WIDE ->
                    if (portrait) camera.position.copy(x = camera.position.x.corner())
                    else camera.position
            }
        val size =
            if (aspect == SocialAspect.SQUARE) minOf(camera.size, CORNER_CAMERA_SIZE)
            else camera.size
        return ReframeOverride(project.background.padding, position, size)
    }

    private fun CameraXPosition.corner(): CameraXPosition =
        if (this == CameraXPosition.CENTER) CameraXPosition.RIGHT else this
}

fun StudioProject.reframed(aspect: SocialAspect?): StudioProject {
    if (aspect == null) return this
    val preset = Reframe.preset(this, aspect)
    val override = reframes[aspect]
    return copy(
        aspectRatio = aspect.aspectRatio,
        background = background.copy(padding = override?.padding ?: checkNotNull(preset.padding)),
        camera =
            camera.copy(
                position = override?.cameraPosition ?: checkNotNull(preset.cameraPosition),
                size = override?.cameraSize ?: checkNotNull(preset.cameraSize),
            ),
    )
}

fun StudioProject.editingReframe(aspect: SocialAspect?, edited: StudioProject): StudioProject {
    if (aspect == null) return edited
    val shown = reframed(aspect)
    val previous = reframes[aspect] ?: ReframeOverride()
    val override =
        ReframeOverride(
            padding =
                edited.background.padding.takeIf { it != shown.background.padding }
                    ?: previous.padding,
            cameraPosition =
                edited.camera.position.takeIf { it != shown.camera.position }
                    ?: previous.cameraPosition,
            cameraSize =
                edited.camera.size.takeIf { it != shown.camera.size } ?: previous.cameraSize,
        )
    return edited.copy(
        aspectRatio = aspectRatio,
        background = edited.background.copy(padding = background.padding),
        camera = edited.camera.copy(position = camera.position, size = camera.size),
        reframes =
            if (override == ReframeOverride()) reframes - aspect
            else reframes + (aspect to override),
    )
}
