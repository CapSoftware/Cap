package so.cap.mobile

import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CaptionStyle
import so.cap.kit.EditRange
import so.cap.kit.SpokenWord
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.Transcript
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.CaptionsPanel
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioSpeech

class StudioCaptionsPanelTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun captionsExposeTheDesignStylesAndLeadToTheWords() {
        lateinit var editor: StudioEditorModel
        compose.setContent {
            CapTheme(darkTheme = true) {
                val scope = rememberCoroutineScope()
                editor = remember { StudioEditorModel(project(), scope) {} }
                CaptionsPanel(
                    model = editor,
                    transcript = transcript(),
                    state = StudioSpeech.State.Idle,
                    modelStatus = SpeechModelStatus.Ready,
                    modelBytes = 1,
                    onTranscribe = {},
                    onCancel = {},
                    onDownloadModel = {},
                    onUseMobileData = {},
                )
            }
        }

        compose.onNodeWithTag("studio-captions-style-plain").assertIsSelected()
        compose.onNode(hasText("Block")).assertExists()
        compose.onNode(hasText("Word by word")).assertExists()

        compose.onNodeWithTag("studio-captions-style-block").performClick()
        compose.runOnIdle { assertEquals(CaptionStyle.BOLD, editor.project.captions.style) }

        compose.onNodeWithTag("studio-captions-words").performClick()
        compose.runOnIdle { assertEquals(StudioEditorModel.Tool.WORDS, editor.tool) }
    }

    private fun project() =
        StudioProject(
            id = "captions-test",
            title = "Captions test",
            createdAt = 0,
            recording = StudioRecording(20.0, StudioTrack(1080, 1920), microphone = true),
            clips = listOf(EditRange(0.0, 20.0)),
        )

    private fun transcript() =
        Transcript(
            "whisper.cpp",
            "base.en-q5_1",
            "en",
            listOf(
                SpokenWord("First", 2.0, 2.4, 0.9),
                SpokenWord("line.", 2.4, 2.8, 0.9),
                SpokenWord("Second", 6.0, 6.4, 0.9),
                SpokenWord("line.", 6.4, 6.8, 0.9),
            ),
        )
}
