package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import so.cap.kit.ModelFailure
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.settings.CaptionSettingsContent

class CaptionSettingsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun downloadStatesAndRemovalNeverOptInToMobileData() {
        var status by mutableStateOf<SpeechModelStatus>(SpeechModelStatus.Absent)
        val actions = mutableListOf<String>()
        compose.setContent {
            CapTheme {
                Box(Modifier.width(320.dp)) {
                    CaptionSettingsContent(
                        status = status,
                        size = 100_000_000,
                        mobileData = false,
                        onDownload = { actions += "download" },
                        onCancel = { actions += "cancel" },
                        onDelete = { actions += "delete" },
                        onMobileData = { actions += "mobile data" },
                        onBack = {},
                    )
                }
            }
        }
        compose.onNode(hasText("Not installed")).assertIsDisplayed()
        compose.onNode(hasText("Download model")).performScrollTo().performClick()
        compose.runOnIdle {
            assertEquals(listOf("download"), actions)
            status = SpeechModelStatus.Waiting
        }
        compose.onNode(hasText("Waiting for Wi-Fi")).performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("speech-mobile-data").assertIsOff()
        compose.runOnIdle { status = SpeechModelStatus.Downloading(42, 100) }
        val progress =
            compose.onNodeWithTag("caption-model-progress").performScrollTo().fetchSemanticsNode()
        assertEquals(
            0.42f,
            progress.config[SemanticsProperties.ProgressBarRangeInfo].current,
            0.001f,
        )
        compose.onNode(hasText("Downloading 42%")).assertIsDisplayed()
        compose.onNode(hasText("Cancel download")).performScrollTo().performClick()
        compose.runOnIdle { status = SpeechModelStatus.Failed(ModelFailure.HASH) }
        compose
            .onNode(hasText("The download didn’t match the expected file and was deleted."))
            .performScrollTo()
            .assertIsDisplayed()
        compose.onNode(hasText("Retry")).performScrollTo().performClick()
        compose.runOnIdle { status = SpeechModelStatus.Ready }
        compose.onNode(hasText("Available offline")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Delete model")).performScrollTo().performClick()
        compose.onNode(hasText("Keep model")).performClick()
        compose.onNode(hasText("Delete the speech model?")).assertDoesNotExist()
        compose.onNodeWithTag("speech-mobile-data").assertIsOff()
        compose.runOnIdle {
            assertEquals(listOf("download", "cancel", "download"), actions)
            status = SpeechModelStatus.Unsupported
        }
        compose.onNode(hasText("Unavailable")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Download model")).assertDoesNotExist()
        compose.onNodeWithTag("speech-mobile-data").assertDoesNotExist()
    }
}
