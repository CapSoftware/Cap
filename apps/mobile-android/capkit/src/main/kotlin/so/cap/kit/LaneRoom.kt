package so.cap.kit

/** How the lanes under the film share the room there is, all in one unit. */
object LaneRoom {
    /**
     * The height of each lane in [full], or [slim] for the last ones when they don't all fit, so
     * that a small screen still shows that something is there. Lanes that don't fit at all are left
     * out. [gap] comes with every lane, [slimGap] with every slim one.
     */
    fun heights(
        full: List<Double>,
        room: Double,
        gap: Double,
        slim: Double,
        slimGap: Double,
    ): List<Double> {
        val thin = slim + slimGap
        for (whole in full.size downTo 0) {
            val taken = full.take(whole).sumOf { it + gap }
            if (taken + (full.size - whole) * thin <= room)
                return full.take(whole) + List(full.size - whole) { slim }
        }
        return List((room / thin).toInt().coerceIn(0, full.size)) { slim }
    }
}
