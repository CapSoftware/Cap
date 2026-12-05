package so.cap.mobile

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element

class BackupRulesTest {
    private val android = "http://schemas.android.com/apk/res/android"

    private fun parse(path: String): Element =
        DocumentBuilderFactory.newInstance()
            .apply { isNamespaceAware = true }
            .newDocumentBuilder()
            .parse(File(path))
            .documentElement

    private fun children(element: Element, name: String): List<Element> {
        val nodes = element.getElementsByTagName(name)
        return (0 until nodes.length).map { nodes.item(it) as Element }
    }

    private fun excludesTheWholeDataDirectory(section: Element): Boolean =
        children(section, "include").isEmpty() &&
            children(section, "exclude").any {
                it.getAttribute("domain") == "root" && it.getAttribute("path") == "."
            }

    @Test
    fun cloudBackupAndDeviceTransferBothLeaveOutTheDataDirectory() {
        val rules = parse("src/main/res/xml/data_extraction_rules.xml")

        assertTrue(excludesTheWholeDataDirectory(children(rules, "cloud-backup").single()))
        assertTrue(excludesTheWholeDataDirectory(children(rules, "device-transfer").single()))
    }

    @Test
    fun theOlderBackupRulesLeaveOutTheDataDirectory() {
        assertTrue(excludesTheWholeDataDirectory(parse("src/main/res/xml/full_backup_content.xml")))
    }

    @Test
    fun theManifestSwitchesBackupOffAndNamesBothRuleFiles() {
        val application = children(parse("src/main/AndroidManifest.xml"), "application").single()

        assertEquals("false", application.getAttributeNS(android, "allowBackup"))
        assertEquals(
            "@xml/data_extraction_rules",
            application.getAttributeNS(android, "dataExtractionRules"),
        )
        assertEquals(
            "@xml/full_backup_content",
            application.getAttributeNS(android, "fullBackupContent"),
        )
    }
}
