package so.cap.kit

class TalkingWhileMuted {
    private var said = false
    private var talked = 0L
    private var last = 0L

    fun heard(level: Float, muted: Boolean, nowMillis: Long): Boolean {
        val passed = (nowMillis - last).coerceIn(0, LONGEST_GAP)
        last = nowMillis
        if (said) return false
        if (!muted) {
            talked = 0
            return false
        }
        talked = if (level >= SPEECH) talked + passed else (talked - passed / 2).coerceAtLeast(0)
        if (talked < ENOUGH) return false
        said = true
        return true
    }

    private companion object {
        const val SPEECH = 0.45f
        const val ENOUGH = 700L
        const val LONGEST_GAP = 250L
    }
}
