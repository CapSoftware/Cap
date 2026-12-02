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
        assertEquals(SpeechCpu.BASELINE_LIBRARY, SpeechCpu.library("arm64-v8a", features))
    }

    @Test
    fun theSameCortexA53PhoneRunningA32BitBuildGetsTheNeonLibrary() {
        val features = SpeechCpu.features(cpuinfo("snapdragon-625-armeabi"))

        assertEquals(SpeechCpu.LIBRARY, SpeechCpu.library("armeabi-v7a", features))
    }

    @Test
    fun theEmulatorGetsTheDotProductLibrary() {
        val features = SpeechCpu.features(cpuinfo("emulator-api35"))

        assertEquals(SpeechCpu.LIBRARY, SpeechCpu.library("arm64-v8a", features))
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

        assertEquals(SpeechCpu.BASELINE_LIBRARY, SpeechCpu.library("arm64-v8a", features))
    }

    @Test
    fun anUnreadableCpuinfoUsesTheBaselineOn64BitAndNothingOn32Bit() {
        val features = SpeechCpu.features("")

        assertEquals(SpeechCpu.BASELINE_LIBRARY, SpeechCpu.library("arm64-v8a", features))
        assertNull(SpeechCpu.library("armeabi-v7a", features))
    }

    @Test
    fun anX86PhoneOrChromebookGetsTheBaselineBuildWhateverItsCpuinfoSays() {
        assertEquals(SpeechCpu.LIBRARY, SpeechCpu.library("x86_64", emptySet()))
        assertEquals(SpeechCpu.LIBRARY, SpeechCpu.library("x86_64", setOf("sse4_2", "avx2")))
    }
}
