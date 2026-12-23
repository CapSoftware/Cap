package so.cap.mobile.features.edit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class EditFilesTest {
    @get:Rule val cache = TemporaryFolder()

    private val files by lazy { EditFiles(cache.root) }

    private fun keep(id: String, seconds: Double) {
        files.folder.mkdirs()
        EditFiles.Kind.entries.forEach { files.file(id, seconds, it).writeText(id) }
    }

    private fun kept() = files.folder.list().orEmpty().sorted()

    @Test
    fun aDeletedCapTakesItsFilesAndNoOthers() {
        keep("cap_a", 70.0)
        keep("cap_a", 63.5)
        keep("cap_a-1", 70.0)

        files.forget("cap_a")

        assertEquals(
            listOf("cap_a-1-70000.film", "cap_a-1-70000.near", "cap_a-1-70000.sound"),
            kept(),
        )
    }

    @Test
    fun aVideoOfAnotherLengthReplacesTheFilesOfTheOldOne() {
        keep("cap_a", 70.0)
        keep("cap_a", 63.5)

        files.keepOnly("cap_a", 63.5)

        assertEquals(listOf("cap_a-63500.film", "cap_a-63500.near", "cap_a-63500.sound"), kept())
    }

    @Test
    fun signingOutLeavesNothing() {
        keep("cap_a", 70.0)
        keep("cap_b", 12.0)

        files.forgetAll()

        assertFalse(files.folder.exists())
        files.forget("cap_a")
    }
}
