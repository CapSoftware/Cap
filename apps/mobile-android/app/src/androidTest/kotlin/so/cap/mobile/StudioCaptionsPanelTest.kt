package so.cap.mobile

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CaptionStyle
import so.cap.kit.Cut
import so.cap.kit.CutKind
import so.cap.kit.EditRange
import so.cap.kit.SpokenWord
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.Transcript
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.CaptionsActions
import so.cap.mobile.features.studio.CaptionsRow
import so.cap.mobile.features.studio.CaptionsState
import so.cap.mobile.features.studio.CleanupPanel
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioSpeech

class StudioCaptionsPanelTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private var state by
        mutableStateOf(
            CaptionsState(
                null,
                StudioSpeech.State.Idle,
                SpeechModelStatus.Absent,
                32_000_000,
                isFetching = false,
            )
        )
    private val editor = StudioEditorModel(project(), MainScope()) {}
    private val calls = mutableListOf<String>()

    private fun showCaptions() = compose.setContent {
        CapTheme(darkTheme = true) {
            CaptionsRow(
                editor,
                state,
                CaptionsActions({ calls += "begin" }, { calls += "stop" }, { calls += "data" }),
                Modifier.fillMaxWidth().height(72.dp),
            )
        }
    }

    private fun style(name: String) = compose.onNodeWithTag("studio-captions-style-$name")

    @Test
    fun choosingAStyleTurnsCaptionsOnAndStartsWritingThemOnce() {
        showCaptions()
        style("off").assertIsSelected()

        style("block").performScrollTo().performClick()

        style("block").assertIsSelected()
        compose.runOnIdle {
            assertEquals(CaptionStyle.BOLD, editor.project.captions.style)
            assertTrue(editor.project.captions.enabled)
            assertEquals(listOf("begin"), calls)
            state =
                CaptionsState(transcript().words, state.speech, SpeechModelStatus.Ready, 1, false)
        }
        style("wordbyword").performScrollTo().performClick()
        compose.runOnIdle {
            assertEquals(CaptionStyle.HIGHLIGHT, editor.project.captions.style)
            assertEquals(listOf("begin"), calls)
        }
        style("off").performScrollTo().performClick()
        compose.runOnIdle { assertFalse(editor.project.captions.enabled) }
        compose.onNodeWithTag("studio-captions-words").performScrollTo().performClick()
        compose.runOnIdle { assertEquals(StudioEditorModel.Tool.WORDS, editor.tool) }
    }

    @Test
    fun theRowSaysWhatIsHappeningAndOffersTheOneThingToDoAboutIt() {
        showCaptions()
        val action = compose.onNodeWithTag("studio-captions-action")
        action.assertDoesNotExist()

        compose.runOnIdle {
            state = CaptionsState(null, StudioSpeech.State.Idle, SpeechModelStatus.Waiting, 1, true)
        }
        action.performClick()
        compose.runOnIdle {
            state =
                CaptionsState(
                    null,
                    StudioSpeech.State.Transcribing(40, null),
                    SpeechModelStatus.Ready,
                    1,
                    false,
                )
        }
        action.performClick()

        compose.runOnIdle { assertEquals(listOf("data", "stop"), calls) }
    }

    @Test
    fun cleanupSelectionChangesTheSavingAndRemoveAppliesOnlyTheChosenCuts() {
        val filler = Cut(4.0, 5.0, CutKind.FILLER, "um", remove = true)
        val silence = Cut(11.0, 17.0, CutKind.SILENCE, "", remove = true)
        val kept = Cut(19.0, 20.0, CutKind.FILLER, "uh", remove = false)
        var applied = emptyList<Cut>()
        var played: Cut? = null
        var closed = false
        compose.setContent {
            CapTheme(darkTheme = true) {
                CleanupPanel(
                    cuts = listOf(filler, silence, kept),
                    fillersUnavailable = false,
                    state = StudioSpeech.State.Idle,
                    modelStatus = SpeechModelStatus.Ready,
                    modelBytes = 1,
                    onTranscribe = {},
                    onCancel = {},
                    onDownloadModel = {},
                    onUseMobileData = {},
                    onPlay = { played = it },
                    onApply = { applied = it },
                    onClose = { closed = true },
                )
            }
        }

        compose.onNode(hasText("3")).assertExists()
        compose.onNode(hasText("0:07")).assertExists()
        compose.onNode(hasContentDescription("Remove the silence at 0:11")).performClick()
        compose.onNode(hasText("0:01")).assertExists()
        compose.onNode(hasContentDescription("Play the cut at 0:11")).performClick()
        compose.runOnIdle { assertEquals(silence, played) }

        compose.runOnIdle { assertTrue(applied.isEmpty()) }
        compose.onNodeWithTag("cleanup-apply").performClick()
        compose.runOnIdle {
            assertEquals(listOf(filler), applied)
            assertTrue(!closed)
            applied = emptyList()
        }
        compose.onNode(hasText("Done")).performClick()
        compose.runOnIdle {
            assertTrue(applied.isEmpty())
            assertTrue(closed)
        }
    }

    @Test
    fun cleanupFindsPausesBeforeTheSpeechModelIsInstalled() {
        assertFindsPausesWithout(SpeechModelStatus.Absent)
    }

    @Test
    fun cleanupFindsPausesOnAPhoneThatCannotRunTheSpeechModel() {
        assertFindsPausesWithout(SpeechModelStatus.Unsupported)
    }

    private fun assertFindsPausesWithout(status: SpeechModelStatus) {
        var started = 0
        compose.setContent {
            CapTheme(darkTheme = true) {
                CleanupPanel(
                    cuts = null,
                    fillersUnavailable = false,
                    state = StudioSpeech.State.Idle,
                    modelStatus = status,
                    modelBytes = 1,
                    onTranscribe = { started++ },
                    onCancel = {},
                    onDownloadModel = {},
                    onUseMobileData = {},
                    onPlay = {},
                    onApply = {},
                    onClose = {},
                )
            }
        }

        compose.onNode(hasText("Find pauses")).performClick()

        compose.runOnIdle { assertEquals(1, started) }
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
