package so.cap.mobile.features.studio

/** The one thing picked out on the Studio timeline. The rest of the editor shows its tools. */
sealed interface TimelineSelection {
    data object Nothing : TimelineSelection

    data class Clip(val index: Int) : TimelineSelection

    data class Zoom(val index: Int) : TimelineSelection

    data object Camera : TimelineSelection

    /** A page of the caption track. */
    data class Caption(val index: Int) : TimelineSelection

    data class Hidden(val index: Int) : TimelineSelection
}
