package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SpeechCpuTest {
    private fun cpuinfo(name: String): String =
        checkNotNull(SpeechCpuTest::class.java.getResource("/cpuinfo/$name.txt")) {
                "No cpuinfo named $name"
            }
            .readText()

    @Test
    fun aCortexA53PhoneGetsTheBaselineLibrary() {
        val features = SpeechCpu.features(cpuinfo("snapdragon-625"))

        assertTrue(features.toString(), "asimd" in features)
        assertEquals(SpeechCpu.BASELINE_LIBRARY, SpeechCpu.library(listOf("arm64-v8a"), features))
    }

    @Test
    fun theSameCortexA53PhoneRunningA32BitBuildGetsTheNeonLibrary() {
        val features = SpeechCpu.features(cpuinfo("snapdragon-625-armeabi"))

        assertEquals(SpeechCpu.LIBRARY, SpeechCpu.library(listOf("armeabi-v7a"), features))
    }

    @Test
    fun theEmulatorGetsTheDotProductLibrary() {
        val features = SpeechCpu.features(cpuinfo("emulator-api35"))

        assertEquals(SpeechCpu.LIBRARY, SpeechCpu.library(listOf("arm64-v8a"), features))
    }

    @Test
    fun anExtensionMissingOnOneCoreRulesItOutForAll() {
        val features =
            SpeechCpu.features(
                """
                processor	: 0
                Features	: fp asimd fphp asimdhp asimddp

                processor	: 1
                Features	: fp asimd fphp asimdhp
                """
                    .trimIndent()
            )

        assertEquals(SpeechCpu.BASELINE_LIBRARY, SpeechCpu.library(listOf("arm64-v8a"), features))
    }

    @Test
    fun anUnreadableCpuinfoUsesTheBaselineOn64BitAndNothingOn32Bit() {
        val features = SpeechCpu.features("")

        assertEquals(SpeechCpu.BASELINE_LIBRARY, SpeechCpu.library(listOf("arm64-v8a"), features))
        assertNull(SpeechCpu.library(listOf("armeabi-v7a"), features))
    }

    @Test
    fun anX86DeviceUsesTheServerTranscriptEvenWhenItCanTranslateArmCode() {
        val translating = listOf("x86_64", "x86", "arm64-v8a", "armeabi-v7a")
        val emulator = SpeechCpu.features(cpuinfo("emulator-api35"))

        assertNull(SpeechCpu.library(translating, emulator))
        assertNull(SpeechCpu.library(translating, setOf("sse4_2", "avx2")))
        assertNull(SpeechCpu.library(listOf("x86"), emptySet()))
        assertNull(SpeechCpu.library(emptyList(), emulator))
    }

    @Test
    fun anArmDeviceLoadsTheLibraryForItsPrimaryAbi() {
        val emulator = SpeechCpu.features(cpuinfo("emulator-api35"))

        assertEquals(SpeechCpu.LIBRARY, SpeechCpu.library(listOf("arm64-v8a"), emulator))
        assertEquals(
            SpeechCpu.LIBRARY,
            SpeechCpu.library(listOf("arm64-v8a", "armeabi-v7a", "armeabi"), emulator),
        )
        assertEquals(
            SpeechCpu.BASELINE_LIBRARY,
            SpeechCpu.library(
                listOf("arm64-v8a", "armeabi-v7a", "armeabi"),
                SpeechCpu.features(cpuinfo("snapdragon-625")),
            ),
        )
    }

    @Test
    fun theModelRunsOnTheFastCoresOnly() {
        val pixel = List(4) { 1_803_000L } + List(2) { 2_253_000L } + List(2) { 2_802_000L }
        val flagship = List(2) { 4_320_000L } + List(6) { 3_530_000L }

        assertEquals(4, SpeechCpu.threads(pixel))
        assertEquals(6, SpeechCpu.threads(flagship))
        assertEquals(1, SpeechCpu.threads(listOf(2_000_000L)))
    }

    @Test
    fun coresThatDoNotSayHowFastTheyAreGetAFewThreads() {
        assertEquals(4, SpeechCpu.threads(List(8) { null }))
        assertEquals(2, SpeechCpu.threads(List(2) { null }))
        assertEquals(1, SpeechCpu.threads(emptyList()))
    }

    @Test
    fun aCpuWithoutDotProductsIsNotAFastOne() {
        assertTrue(SpeechCpu.runsWell(SpeechCpu.features(cpuinfo("emulator-api35"))))
        assertTrue(!SpeechCpu.runsWell(SpeechCpu.features(cpuinfo("snapdragon-625"))))
    }

    @Test
    fun leavesACoreFreeOnlyWhenItWouldTakeThemAll() {
        assertEquals(3, SpeechCpu.sharing(threads = 4, cores = 4))
        assertEquals(4, SpeechCpu.sharing(threads = 4, cores = 8))
        assertEquals(1, SpeechCpu.sharing(threads = 1, cores = 1))
    }
}
