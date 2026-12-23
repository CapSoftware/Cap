package so.cap.kit

/**
 * The last [size] levels of a voice, newest first, read while drawing without allocating. The hum
 * of a quiet room is not a voice, so it leaves the trail still.
 */
class VoiceTrail(val size: Int) {
    private val levels = FloatArray(size)
    private var head = 0
    private var heard = 0

    val isStill: Boolean
        get() = heard == 0

    fun push(level: Float) {
        val voice = ((level - ROOM) / (1f - ROOM)).coerceIn(0f, 1f)
        head = (head + size - 1) % size
        if (levels[head] > 0f) heard--
        if (voice > 0f) heard++
        levels[head] = voice
    }

    fun clear() {
        levels.fill(0f)
        heard = 0
    }

    operator fun get(age: Int): Float = if (age in 0 until size) levels[(head + age) % size] else 0f

    /** Between samples, so a level can travel smoothly over marks that are not one sample apart. */
    fun at(age: Float): Float {
        val index = age.toInt()
        val share = age - index
        return this[index] * (1f - share) + this[index + 1] * share
    }

    companion object {
        const val ROOM = 0.2f
    }
}
