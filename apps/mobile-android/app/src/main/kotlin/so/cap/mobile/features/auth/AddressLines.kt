package so.cap.mobile.features.auth

/** Where each part of the address page starts, in pixels from the top of what scrolls. */
internal data class AddressLines(
    val detail: Int = 0,
    val entry: Int = 0,
    val status: Int = 0,
    val statusEnd: Int = 0,
    val actionEnd: Int = 0,
) {
    /**
     * Where the page rests in [room], always at the top of a line. The title goes first. The entry
     * and what is said about it stay in view, and once the person is [stuck], so does the button
     * that gets them out.
     */
    fun stop(room: Int, stuck: Boolean): Int {
        if (actionEnd <= room) return 0
        val end = if (stuck) actionEnd else statusEnd
        return listOf(detail, entry).firstOrNull { end - it <= room }
            ?: if (stuck) status else entry
    }
}
