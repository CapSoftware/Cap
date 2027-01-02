package so.cap.mobile.app

import java.io.File

/**
 * Clears a person's files off the phone. It knows what may stay and removes the rest, so whatever a
 * new feature keeps in these folders goes too.
 */
internal class SignOutFiles(
    private val cache: File,
    private val kept: File,
    /** Caches that empty themselves and hold their index open. */
    private val open: Set<File>,
) {
    fun clear() {
        for (folder in listOf(cache, kept)) {
            folder
                .walkTopDown()
                .onEnter { !stays(it) }
                .filter { it.isFile && !stays(it) }
                .toList()
                .forEach { it.delete() }
        }
    }

    private fun stays(file: File) =
        file in open || (file.parentFile == kept && STAYS.any(file.name::startsWith))

    private companion object {
        /** Speech models, the work queue, and how the last person signed in. */
        val STAYS = listOf("models", "androidx.work.", "sign-in.json", "session")
    }
}
