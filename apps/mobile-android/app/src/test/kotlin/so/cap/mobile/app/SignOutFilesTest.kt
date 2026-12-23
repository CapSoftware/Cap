package so.cap.mobile.app

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class SignOutFilesTest {
    @get:Rule val folder = TemporaryFolder()

    private lateinit var cache: File
    private lateinit var kept: File

    @Before
    fun folders() {
        cache = folder.newFolder("cache")
        kept = folder.newFolder("no_backup")
    }

    private fun File.holds(vararg names: String) = names.forEach { name ->
        resolve(name).apply { parentFile!!.mkdirs() }.writeText(name)
    }

    private fun File.names() =
        walkTopDown().filter { it.isFile }.map { it.relativeTo(this).path }.toSet()

    private fun clear() = SignOutFiles(cache, kept, open = setOf(cache.resolve("images"))).clear()

    @Test
    fun filesNobodyMentionedGoFromBothFolders() {
        cache.holds("edit/cap_rec.film", "loose.mp4", "a-new-feature/deep/down.bin")
        kept.holds("uploads/orphan.mp4", "a-new-feature/draft.json", "drafts/models")
        clear()
        assertEquals(emptySet<String>(), cache.names())
        assertEquals(emptySet<String>(), kept.names())
    }

    @Test
    fun whatBelongsToThePhoneStays() {
        cache.holds("images/journal")
        kept.holds("models/tiny/weights.bin", "androidx.work.workdb", "sign-in.json", "session")
        clear()
        assertEquals(setOf("images/journal"), cache.names())
        assertEquals(
            setOf("models/tiny/weights.bin", "androidx.work.workdb", "sign-in.json", "session"),
            kept.names(),
        )
    }

    @Test
    fun theFoldersAFeatureIsAboutToWriteToAreStillThere() {
        kept.holds("uploads/pending.json")
        clear()
        assertEquals(true, kept.resolve("uploads").isDirectory)
    }
}
