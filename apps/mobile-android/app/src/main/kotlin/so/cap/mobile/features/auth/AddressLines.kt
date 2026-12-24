package so.cap.mobile.features.auth

/**
 * Where each part of the address page starts, in pixels from the top of what scrolls. The actions
 * stand at the foot of the page, so they are given by height: [action] is the first of them and
 * [actions] all, each with the air it keeps above the keyboard.
 */
internal data class AddressLines(
    val detail: Int = 0,
    val entry: Int = 0,
    val status: Int = 0,
    val statusEnd: Int = 0,
    val action: Int = 0,
    val actions: Int = 0,
) {
    /**
     * Where the page rests in [room], always at the top of a line. The detail goes first, to keep
     * every action in view, or else the first of them. What the person types stays, unless they are
     * [stuck] and only the button that gets them out fits below what went wrong.
     */
    fun stop(room: Int, stuck: Boolean): Int {
        if (statusEnd + actions <= room) return 0
        for (end in listOfNotNull(actions, action, 0.takeUnless { stuck })) {
            listOf(detail, entry)
                .firstOrNull { statusEnd + end - it <= room }
                ?.let {
                    return it
                }
        }
        return if (stuck) status else entry
    }
}
