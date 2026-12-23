package so.cap.mobile.features.edit

import java.io.File
import kotlin.math.roundToLong

/**
 * Pictures and sound of uploaded Caps that were opened for editing, kept so they are there at once
 * the next time. They go with the Cap, and all of them go when somebody signs out.
 */
class EditFiles(cache: File) {
    val folder = cache.resolve("edit")

    /** One file of a video that is [seconds] long. Files of an earlier cut no longer fit it. */
    internal fun file(id: String, seconds: Double, kind: Kind): File =
        folder.resolve("$id-${(seconds * 1000).roundToLong()}.${kind.extension}")

    internal fun keepOnly(id: String, seconds: Double) {
        val kept = Kind.entries.map { file(id, seconds, it) }
        of(id).filter { it !in kept }.forEach(File::delete)
    }

    fun forget(id: String) = of(id).forEach { it.delete() }

    fun forgetAll() {
        folder.deleteRecursively()
    }

    private fun of(id: String): List<File> {
        val names = Regex("${Regex.escape(id)}-\\d+\\.\\w+")
        return folder.listFiles { file -> names.matches(file.name) }.orEmpty().toList()
    }

    internal enum class Kind(val extension: String) {
        Film("film"),
        Near("near"),
        Sound("sound"),
    }
}
