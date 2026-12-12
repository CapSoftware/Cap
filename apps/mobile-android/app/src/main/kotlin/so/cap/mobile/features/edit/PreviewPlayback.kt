package so.cap.mobile.features.edit

import so.cap.kit.EditTimeline

interface PreviewPlayback {
    fun show(timeline: EditTimeline, output: Double)

    fun seek(output: Double, exact: Boolean)

    fun seekSource(time: Double, exact: Boolean)

    fun play()

    fun pause()
}

interface PreviewListener {
    fun played(output: Double)

    fun ended()

    fun previewShown()

    fun previewFailed()
}
