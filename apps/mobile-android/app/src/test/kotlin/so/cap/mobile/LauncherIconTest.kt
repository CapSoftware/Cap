package so.cap.mobile

import java.io.File
import javax.xml.XMLConstants
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Document
import org.w3c.dom.Element

class LauncherIconTest {
    @Test
    fun foregroundMatchesTheOfficialArtworkAtTheDesignSize() {
        val paths = resourcePaths(foregroundIcon)

        assertEquals(
            listOf("#4785FF", "#ADC9FF", "#FFFFFF"),
            paths.map { it.androidAttribute("fillColor") },
        )
        assertEquals(
            listOf(outerCircle, middleCircle, innerCircle),
            paths.map { it.androidAttribute("pathData") },
        )
    }

    @Test
    fun monochromeKeepsTheTwoInkBandsOfTheOfficialArtwork() {
        val paths = resourcePaths(monochromeIcon)

        assertEquals(listOf("#000000", "#000000"), paths.map { it.androidAttribute("fillColor") })
        assertEquals("evenOdd", paths[0].androidAttribute("fillType"))
        assertEquals(
            listOf(outerCircle + middleCircle, innerCircle),
            paths.map { it.androidAttribute("pathData") },
        )
    }

    @Test
    fun launcherVectorsUseTheDesignViewportInsideTheAdaptiveIconCanvas() {
        for (path in listOf(foregroundIcon, monochromeIcon)) {
            val vector = resource(path).documentElement

            assertEquals("108dp", vector.androidAttribute("width"))
            assertEquals("108dp", vector.androidAttribute("height"))
            assertEquals("104", vector.androidAttribute("viewportWidth"))
            assertEquals("104", vector.androidAttribute("viewportHeight"))
        }
    }

    @Test
    fun adaptiveIconUsesAWhiteBackgroundAndTheVectorLayers() {
        val icon = resource("mipmap-anydpi/ic_launcher.xml").documentElement

        assertEquals(
            "@color/ic_launcher_background",
            icon.getElementsByTagName("background").item(0).androidAttribute("drawable"),
        )
        assertEquals(
            "@drawable/ic_launcher_foreground",
            icon.getElementsByTagName("foreground").item(0).androidAttribute("drawable"),
        )
        assertEquals(
            "@drawable/ic_launcher_monochrome",
            icon.getElementsByTagName("monochrome").item(0).androidAttribute("drawable"),
        )
    }

    @Test
    fun notificationIconIsTheDesignedWhiteRingOnTransparency() {
        val path = resourcePaths("drawable/ic_notification.xml").single()

        assertEquals("#00000000", path.androidAttribute("fillColor"))
        assertEquals("#FFFFFF", path.androidAttribute("strokeColor"))
        assertEquals("3", path.androidAttribute("strokeWidth"))
        assertEquals(
            "M3.5,12a8.5,8.5 0 1,0 17,0a8.5,8.5 0 1,0 -17,0z",
            path.androidAttribute("pathData"),
        )
    }

    private fun resourcePaths(path: String): List<Element> {
        val nodes = resource(path).getElementsByTagName("path")
        return List(nodes.length) { nodes.item(it) as Element }
    }

    private fun resource(path: String): Document {
        val base = File(requireNotNull(System.getProperty("user.dir")))
        val file =
            listOf(
                    File(base, "src/main/res/$path"),
                    File(base, "app/src/main/res/$path"),
                    File(base, "apps/mobile-android/app/src/main/res/$path"),
                )
                .firstOrNull(File::isFile) ?: error("Resource not found: $path")
        val factory =
            DocumentBuilderFactory.newInstance().apply {
                isNamespaceAware = true
                setFeature(XMLConstants.FEATURE_SECURE_PROCESSING, true)
            }
        return factory.newDocumentBuilder().parse(file)
    }

    private fun Any?.androidAttribute(name: String): String =
        (this as Element).getAttributeNS("http://schemas.android.com/apk/res/android", name)

    private companion object {
        const val foregroundIcon = "drawable/ic_launcher_foreground.xml"
        const val monochromeIcon = "drawable/ic_launcher_monochrome.xml"
        const val outerCircle =
            "M30.02020202,52a21.97979798,21.97979798 0 1,0 43.95959596,0a21.97979798,21.97979798 0 1,0 -43.95959596,0z"
        const val middleCircle =
            "M34.14141414,52a17.85858586,17.85858586 0 1,0 35.71717172,0a17.85858586,17.85858586 0 1,0 -35.71717172,0z"
        const val innerCircle =
            "M38.26262626,52a13.73737374,13.73737374 0 1,0 27.47474748,0a13.73737374,13.73737374 0 1,0 -27.47474748,0z"
    }
}
