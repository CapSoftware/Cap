package so.cap.mobile.features.studio

import so.cap.kit.CameraPlace
import so.cap.kit.StudioProject

/** Turns fingers on the picture into edits. Shape changes only touch the shape being shown. */
class StudioTouchActions(private val model: StudioEditorModel) : StageTouch {
    override fun tap(target: StageTarget, x: Double, y: Double) {
        when {
            target == StageTarget.CAMERA -> model.select(TimelineSelection.Camera)
            target == StageTarget.CAPTIONS -> model.choose(StudioEditorModel.Tool.CAPTIONS)
            model.selectedZoom != null &&
                !model.isPlaying &&
                target == StageTarget.PICTURE &&
                x in 0.0..1.0 &&
                y in 0.0..1.0 -> model.focusZoom(x, y)
            model.selection != TimelineSelection.Nothing -> model.select(TimelineSelection.Nothing)
            target == StageTarget.PICTURE -> model.togglePlay()
        }
    }

    override fun moveCamera(place: CameraPlace) = adjust {
        it.copy(camera = it.camera.copy(place = place))
    }

    override fun sizeCamera(size: Double) = adjust {
        it.copy(camera = it.camera.copy(size = size))
    }

    override fun aim(x: Double, y: Double) = model.adjustZoom(x, y)

    override fun strength(amount: Double) = model.adjustZoomAmount(amount)

    override fun pad(padding: Double) = adjust {
        it.copy(background = it.background.copy(padding = padding))
    }

    override fun lift(lift: Double) = adjust {
        it.copy(captions = it.captions.copy(lift = lift))
    }

    override fun finish() = model.finishAdjusting()

    private fun adjust(edit: (StudioProject) -> StudioProject) =
        model.adjustShown(edit(model.shown))
}

/**
 * While a shape is being chosen the picture can still be framed for it, but nothing is selected.
 */
internal class FramingTouch(private val touch: StageTouch) : StageTouch by touch {
    override fun tap(target: StageTarget, x: Double, y: Double) = Unit
}
