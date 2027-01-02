package so.cap.mobile

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.features.sharein.ShareInActivity
import so.cap.mobile.services.RecorderStartActivity

class ShortcutsTest {
    private val android = "http://schemas.android.com/apk/res/android"

    private fun document(path: String): Element =
        DocumentBuilderFactory.newInstance()
            .apply { isNamespaceAware = true }
            .newDocumentBuilder()
            .parse(File(path))
            .documentElement

    private fun Element.all(tag: String): List<Element> =
        getElementsByTagName(tag).let { nodes ->
            (0 until nodes.length).map { nodes.item(it) as Element }
        }

    @Test
    fun everyModeHasAShortcutThatStartsItWithoutOpeningCap() {
        val intents = document("src/main/res/xml/shortcuts.xml").all("intent")

        assertEquals(
            RecorderLaunchMode.entries.map { DeepLink.recorderUrl(it, start = true) },
            intents.map { it.getAttributeNS(android, "data") },
        )
        assertEquals(
            setOf(RecorderStartActivity::class.java.name),
            intents.map { it.getAttributeNS(android, "targetClass") }.toSet(),
        )
    }

    @Test
    fun foldersShareIntoTheSheet() {
        val target = document("src/main/res/xml/shortcuts.xml").all("share-target").single()

        assertEquals(
            ShareInActivity::class.java.name,
            target.getAttributeNS(android, "targetClass"),
        )
    }

    @Test
    fun eachBuildNamesItsOwnPackageBecauseAndroidDoesNotResolveAResourceThere() {
        val shipped = File("src/main/res/xml/shortcuts.xml").readText()
        val packages =
            document("src/main/res/xml/shortcuts.xml").all("intent").map {
                it.getAttributeNS(android, "targetPackage")
            }

        assertEquals(setOf("so.cap.mobile"), packages.toSet())
        assertEquals(
            shipped.replace(
                "targetPackage=\"so.cap.mobile\"",
                "targetPackage=\"so.cap.mobile.debug\"",
            ),
            File("src/debug/res/xml/shortcuts.xml").readText(),
        )
    }
}
