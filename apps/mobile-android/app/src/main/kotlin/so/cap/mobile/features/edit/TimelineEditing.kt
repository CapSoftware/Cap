package so.cap.mobile.features.edit

import so.cap.kit.EditTimeline
import so.cap.kit.TrimEdge

interface TimelineEditing {
    val timeline: EditTimeline
    val displayedTimeline: EditTimeline
    val outputTime: Double
    val playheadSource: Double
    val isPlaying: Boolean
    val isTrimming: Boolean
    val previewUnavailable: Boolean
    val selectedClip: Int?
    val activeClip: Int?

    fun togglePlay()

    fun seekSource(time: Double)

    fun select(index: Int?)

    fun beginScrub()

    fun scrubSource(time: Double)

    fun endScrub()

    fun beginTrim()

    fun trim(index: Int, edge: TrimEdge, source: Double)

    fun endTrim(index: Int, edge: TrimEdge)
}
