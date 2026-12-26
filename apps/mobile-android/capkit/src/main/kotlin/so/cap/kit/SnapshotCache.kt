package so.cap.kit

import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.DeserializationStrategy
import kotlinx.serialization.SerializationStrategy

class SnapshotCache(private val root: File) {
    private val serial = Dispatchers.IO.limitedParallelism(1)

    suspend fun <T> read(
        serializer: DeserializationStrategy<T>,
        namespace: String,
        key: String,
    ): T? {
        val file = file(namespace, key) ?: return null
        return withContext(serial) {
            try {
                CapJson.json.decodeFromString(serializer, file.readText())
            } catch (_: IOException) {
                null
            } catch (_: IllegalArgumentException) {
                null
            }
        }
    }

    suspend fun <T> write(
        serializer: SerializationStrategy<T>,
        value: T,
        namespace: String,
        key: String,
    ) {
        val file = file(namespace, key) ?: return
        withContext(serial) {
            val text =
                try {
                    CapJson.json.encodeToString(serializer, value)
                } catch (_: IllegalArgumentException) {
                    return@withContext
                }
            var temporary: File? = null
            try {
                Files.createDirectories(file.parentFile.toPath())
                temporary = File.createTempFile("snapshot", ".tmp", file.parentFile)
                temporary.writeText(text)
                Files.move(temporary.toPath(), file.toPath(), StandardCopyOption.ATOMIC_MOVE)
            } catch (_: IOException) {
                temporary?.delete()
                if (file.isDirectory) file.deleteRecursively() else file.delete()
            }
        }
    }

    suspend fun remove(namespace: String, key: String) {
        val file = file(namespace, key) ?: return
        withContext(serial) { file.delete() }
    }

    suspend fun removeAll() {
        withContext(serial) { root.deleteRecursively() }
    }

    private fun file(namespace: String, key: String): File? {
        val directory = CapId.parse(namespace)?.rawValue ?: return null
        val scalars = key.codePoints().toArray()
        if (scalars.size !in 1..MAX_KEY_LENGTH) return null
        val name = StringBuilder()
        for (scalar in scalars) {
            if (Character.getType(scalar) in alphanumerics || scalar == '-'.code) {
                name.appendCodePoint(scalar)
            } else {
                name.append('_')
            }
        }
        return File(File(root, directory), "$name.json")
    }

    private companion object {
        const val MAX_KEY_LENGTH = 200

        val alphanumerics =
            setOf(
                    Character.UPPERCASE_LETTER,
                    Character.LOWERCASE_LETTER,
                    Character.TITLECASE_LETTER,
                    Character.MODIFIER_LETTER,
                    Character.OTHER_LETTER,
                    Character.NON_SPACING_MARK,
                    Character.ENCLOSING_MARK,
                    Character.COMBINING_SPACING_MARK,
                    Character.DECIMAL_DIGIT_NUMBER,
                    Character.LETTER_NUMBER,
                    Character.OTHER_NUMBER,
                )
                .map { it.toInt() }
                .toSet()
    }
}
