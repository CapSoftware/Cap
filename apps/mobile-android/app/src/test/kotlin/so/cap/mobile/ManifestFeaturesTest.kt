package so.cap.mobile

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element

class ManifestFeaturesTest {
    private val android = "http://schemas.android.com/apk/res/android"

    private val manifest: Element =
        DocumentBuilderFactory.newInstance()
            .apply { isNamespaceAware = true }
            .newDocumentBuilder()
            .parse(File("src/main/AndroidManifest.xml"))
            .documentElement

    private fun names(tag: String, filter: (Element) -> Boolean = { true }): Set<String> {
        val nodes = manifest.getElementsByTagName(tag)
        return (0 until nodes.length)
            .map { nodes.item(it) as Element }
            .filter(filter)
            .map { it.getAttributeNS(android, "name") }
            .toSet()
    }

    @Test
    fun everyFeatureAPermissionImpliesIsOptional() {
        val permissions = names("uses-permission")
        val optional = names("uses-feature") { it.getAttributeNS(android, "required") == "false" }
        val implied = permissions.flatMap { IMPLIED_FEATURES[it].orEmpty() }.toSet()

        assertEquals(emptySet<String>(), implied - optional)
    }

    private companion object {
        val IMPLIED_FEATURES =
            mapOf(
                "android.permission.CAMERA" to
                    listOf("android.hardware.camera", "android.hardware.camera.autofocus"),
                "android.permission.RECORD_AUDIO" to listOf("android.hardware.microphone"),
            )
    }
}
