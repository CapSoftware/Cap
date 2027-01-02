package so.cap.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertLeftPositionInRootIsEqualTo
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.EditRange
import so.cap.kit.SpeechAnalysis
import so.cap.kit.SpokenWord
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.Transcript
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.Connection
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioSpeech
import so.cap.mobile.features.studio.WordsModel
import so.cap.mobile.features.studio.WordsPageState
import so.cap.mobile.features.studio.WordsPanel

class StudioWordsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private lateinit var editor: StudioEditorModel
    private lateinit var words: WordsModel
    private var page: WordsPageState? = null
    private var asked = 0
    private var status: SpeechModelStatus by mutableStateOf(SpeechModelStatus.Ready)
    private var analysis: SpeechAnalysis? by mutableStateOf(null)

    private val read =
        SpeechAnalysis(
            silences = listOf(EditRange(4.0, 6.0)),
            speech = listOf(EditRange(1.0, 4.0), EditRange(6.0, 8.0)),
            transcript =
                Transcript(
                    "whisper.cpp",
                    "base.en-q8_0",
                    "en",
                    listOf(
                        word("So", 1.0, 1.3),
                        word("um", 1.5, 1.9),
                        word("open", 2.1, 2.5),
                        word("cap", 2.6, 2.9),
                        word("now.", 3.0, 3.4),
                        word("Then", 6.1, 6.5),
                        word("cap", 6.6, 6.9),
                        word("stops.", 7.0, 7.6),
                    ),
                    aligned = true,
                ),
        )

    private val unread = read.copy(transcript = null, heardUntil = 0.0)

    private fun word(text: String, start: Double, end: Double) = SpokenWord(text, start, end, 0.9)

    private fun show(first: SpeechAnalysis?, model: SpeechModelStatus = SpeechModelStatus.Ready) {
        analysis = first
        status = model
        compose.setContent {
            CapTheme(darkTheme = true) {
                val scope = rememberCoroutineScope()
                editor = remember {
                    StudioEditorModel(
                        StudioProject(
                            "words-test",
                            "Words test",
                            0,
                            StudioRecording(20.0, StudioTrack(1080, 1920), microphone = true),
                        ),
                        scope,
                    ) {}
                }
                words = remember { WordsModel(editor) }
                Box(Modifier.requiredSize(360.dp, 440.dp).background(CapTheme.colors.tray)) {
                    WordsPanel(
                        words,
                        editor,
                        analysis,
                        StudioSpeech.State.Idle,
                        status,
                        60_000_000,
                        Connection.FREE,
                        onShowWords = { asked++ },
                        onUseMobileData = {},
                        onTryAgain = {},
                        onDone = {},
                        onPage = { page = it },
                    )
                }
            }
        }
        compose.waitUntil { first?.transcript == null || page != null }
    }

    private fun place(token: Int): Offset = compose.runOnIdle {
        val page = checkNotNull(page)
        val paragraph = page.view.page.paragraphOf(token)
        val box = checkNotNull(page.view.flows[paragraph].box(token))
        val item = page.list.layoutInfo.visibleItemsInfo.first { it.index == paragraph }
        Offset(
            page.margin + box.middle,
            item.offset - page.list.layoutInfo.viewportStartOffset +
                (box.line + 0.5f) * page.view.style.line,
        )
    }

    private fun gone() = words.page.tokens.indices.filter { words.gone[it] }

    private fun laidOut() = compose.waitUntil { page?.view?.gone?.toList() == words.gone.toList() }

    @Test
    fun wordsAreCutByDraggingAcrossThemAndComeBackFromTheirMark() {
        show(read)
        val from = place(2)
        val to = place(3)
        compose.onNodeWithTag("studio-words-page").performTouchInput {
            down(from)
            moveTo(Offset((from.x + to.x) / 2, from.y))
            moveTo(to)
            up()
        }
        compose.runOnIdle { assertEquals(2..3, words.selection) }

        compose.onNodeWithTag("words-cut").performClick()
        compose.runOnIdle {
            assertEquals(listOf(2, 3), gone())
            assertTrue(editor.isPlaying)
        }
        laidOut()

        val mark = place(2)
        compose.onNodeWithTag("studio-words-page").performTouchInput { click(mark) }
        compose.runOnIdle {
            assertEquals(emptyList<Int>(), gone())
            assertEquals(listOf(EditRange(0.0, 20.0)), editor.timeline.clips)
        }
    }

    @Test
    fun aTapGoesToTheWord() {
        show(read)
        val place = place(8)

        compose.onNodeWithTag("studio-words-page").performTouchInput { click(place) }

        compose.runOnIdle {
            assertEquals(7.0, editor.outputTime, 0.2)
            assertNull(words.selection)
        }
    }

    @Test
    fun fillersAreShownThenCutThenBroughtBack() {
        show(read)

        compose.onNodeWithTag("words-fillers").performClick()
        compose.onNode(hasText("1 filler word")).assertIsDisplayed()
        compose.runOnIdle { assertEquals(listOf(1..1), words.picked) }
        compose.onNodeWithTag("words-cut").performClick()
        compose.runOnIdle { assertEquals(listOf(1), gone()) }
        compose.onNode(hasText("Restore 1 filler")).performClick()
        compose.runOnIdle { assertEquals(emptyList<Int>(), gone()) }
    }

    @Test
    fun aMisheardWordIsFixedEverywhere() {
        show(read)
        compose.runOnIdle { words.select(3..3) }
        compose.onNodeWithTag("words-fix").performClick()

        compose.onNodeWithTag("words-fix-field").performTextReplacement("Cap")
        compose.onNodeWithTag("words-fix-all").performClick()

        compose.waitUntil { words.page.tokens.count { it.text == "Cap" } == 2 }
        compose.runOnIdle { assertEquals(2, editor.project.wordFixes.size) }
    }

    @Test
    fun removingAndRestoringFillersAreInTheSamePlace() {
        show(read)
        val fillers = compose.onNodeWithTag("words-fillers")
        val pauses = compose.onNodeWithTag("words-pauses")
        val left = fillers.getUnclippedBoundsInRoot().left
        val right = pauses.getUnclippedBoundsInRoot().right

        fillers.performClick()
        compose.onNodeWithTag("words-cut").performClick()

        compose.onNode(hasText("Restore 1 filler")).assertIsDisplayed()
        fillers.assertLeftPositionInRootIsEqualTo(left)
        assertEquals(right, pauses.getUnclippedBoundsInRoot().right)
        assertTrue(right <= 360.dp)
    }

    @Test
    fun fixingOffersTheWordWithoutItsFullStop() {
        show(read)
        compose.runOnIdle { words.select(4..4) }
        compose.onNodeWithTag("words-fix").performClick()

        compose.onNodeWithTag("words-fix-field").assertTextEquals("now")
        compose.onNodeWithTag("words-fix-field").performTextReplacement("later")
        compose.onNodeWithTag("words-fix-one").performClick()

        compose.waitUntil { words.page.tokens.any { it.text == "later." } }
    }

    @Test
    fun theFirstTimeSaysWhatItCostsAndAsksOnce() {
        show(unread, SpeechModelStatus.Absent)

        compose.onNode(hasText("Works offline. 60 MB, once.")).assertIsDisplayed()
        compose.onNodeWithTag("words-show").performClick()
        compose.runOnIdle {
            assertEquals(1, asked)
            status = SpeechModelStatus.Downloading(20, 100)
        }
        compose.onNode(hasText("Getting ready, 20%")).assertIsDisplayed()
        compose.onNodeWithTag("words-show").assertDoesNotExist()

        compose.runOnIdle {
            status = SpeechModelStatus.Ready
            analysis = read
        }
        compose.waitUntil { words.page.hasWords }
        compose.onNodeWithTag("words-paragraph-0").assertIsDisplayed()
    }

    @Test
    fun nothingIsOfferedWhenNobodySpeaks() {
        show(
            SpeechAnalysis(listOf(EditRange(0.0, 20.0)), heardUntil = 0.0),
            SpeechModelStatus.Absent,
        )

        compose.waitUntil { words.page.tokens.isNotEmpty() }
        compose.onNode(hasText("No words were heard in this recording.")).assertIsDisplayed()
        compose.onNodeWithTag("words-show").assertDoesNotExist()
        compose.onNodeWithTag("words-pauses").assertDoesNotExist()
        compose.onNodeWithTag("studio-words-page").assertDoesNotExist()
    }

    @Test
    fun aParagraphCanBeCutWithoutDragging() {
        show(read)
        val actions =
            compose
                .onNodeWithTag("words-paragraph-0")
                .fetchSemanticsNode()
                .config
                .getOrNull(SemanticsActions.CustomActions)
                .orEmpty()

        compose.runOnUiThread { actions.first { it.label == "Cut this paragraph" }.action() }

        compose.runOnIdle { assertEquals(words.page.tokens.size, gone().size) }
    }
}
