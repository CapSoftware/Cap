package so.cap.kit

/** What one step of a Studio edit did, so Undo can say what it takes back. */
enum class StudioChange {
    SPLIT,
    TRIM,
    MOVE_CLIP,
    DELETE_CLIP,
    CUT,
    BRING_BACK,
    FIX_WORD,
    SPEED,
    ADD_ZOOM,
    FIND_ZOOMS,
    MOVE_ZOOM,
    KEEP_ZOOM,
    CHANGE_ZOOM,
    DELETE_ZOOM,
    HIDE,
    CHANGE_HIDDEN,
    UNHIDE,
    CAMERA,
    CAPTIONS,
    BACKGROUND,
    FRAME,
    SHAPE,
    OTHER;

    companion object {
        fun between(before: StudioProject, after: StudioProject): StudioChange =
            when {
                before.clips != after.clips -> clips(before.clips, after.clips)
                before.zoomSegments != after.zoomSegments ->
                    zooms(before.zoomSegments, after.zoomSegments)
                before.hidden.size != after.hidden.size ->
                    if (after.hidden.size > before.hidden.size) HIDE else UNHIDE
                before.hidden != after.hidden -> CHANGE_HIDDEN
                before.camera != after.camera -> CAMERA
                before.wordFixes != after.wordFixes -> FIX_WORD
                before.captions != after.captions -> CAPTIONS
                before.background.device != after.background.device -> FRAME
                before.background != after.background -> BACKGROUND
                before.aspectRatio != after.aspectRatio || before.reframes != after.reframes ->
                    SHAPE
                else -> OTHER
            }

        private fun clips(before: List<EditRange>, after: List<EditRange>): StudioChange {
            val kept = after.sumOf { it.duration }
            val had = before.sumOf { it.duration }
            return when {
                changesSpeed(before, after) -> SPEED
                after.size == before.size && after.toSet() == before.toSet() -> MOVE_CLIP
                after.size == before.size && after.zip(before).count { (a, b) -> a != b } == 1 ->
                    TRIM
                after.size == before.size + 1 && kotlin.math.abs(kept - had) < 1e-6 -> SPLIT
                after.size == before.size - 1 && before.containsAll(after) -> DELETE_CLIP
                kept < had -> CUT
                kept > had -> BRING_BACK
                else -> OTHER
            }
        }

        private fun changesSpeed(before: List<EditRange>, after: List<EditRange>) =
            after.any { clip ->
                val middle = (clip.start + clip.end) / 2
                before.any { middle in it.start..it.end && it.speed != clip.speed }
            }

        private fun zooms(before: List<ZoomSegment>, after: List<ZoomSegment>): StudioChange {
            if (after.size < before.size) return DELETE_ZOOM
            if (after.size > before.size) {
                return if ((after - before.toSet()).any { it.suggested }) FIND_ZOOMS else ADD_ZOOM
            }
            val (old, new) =
                before.zip(after).firstOrNull { (a, b) -> a != b } ?: return CHANGE_ZOOM
            return when {
                old.copy(suggested = false) == new -> KEEP_ZOOM
                old.start != new.start || old.end != new.end -> MOVE_ZOOM
                else -> CHANGE_ZOOM
            }
        }
    }
}
