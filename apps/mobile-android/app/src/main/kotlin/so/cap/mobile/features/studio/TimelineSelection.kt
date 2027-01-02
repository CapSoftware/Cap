package so.cap.mobile.features.studio

/** The one thing in the edit that is being worked on, on the timeline or on the picture. */
sealed interface TimelineSelection {
    data object Nothing : TimelineSelection

    data class Clip(val index: Int) : TimelineSelection

    data class Zoom(val index: Int) : TimelineSelection

    data object Camera : TimelineSelection

    data class Caption(val index: Int) : TimelineSelection

    data class Hidden(val index: Int) : TimelineSelection
}
