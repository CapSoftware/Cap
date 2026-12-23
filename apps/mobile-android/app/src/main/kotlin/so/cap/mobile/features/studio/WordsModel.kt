package so.cap.mobile.features.studio

import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import so.cap.kit.EditRange
import so.cap.kit.PageToken
import so.cap.kit.SpokenPage
import so.cap.kit.StudioProject
import so.cap.kit.UndoHistory

/** What is picked on the page of words, and what happens to the video because of it. */
@Stable
class WordsModel(private val editor: StudioEditorModel) {
    enum class Suggestion {
        FILLERS,
        PAUSES,
    }

    class Done(val suggestion: Suggestion, val count: Int, val seconds: Double)

    var page: SpokenPage by mutableStateOf(SpokenPage(emptyList(), emptyList(), 0.0))
        private set

    var selection: IntRange? by mutableStateOf(null)
        private set

    var suggestion: Suggestion? by mutableStateOf(null)
        private set

    private var skipped: Set<Int> by mutableStateOf(emptySet())
    private var applied: Pair<UndoHistory<StudioProject>, Done>? by mutableStateOf(null)

    var query: String? by mutableStateOf(null)
        private set

    var match: Int by mutableIntStateOf(0)
        private set

    var fixing: Int? by mutableStateOf(null)
        private set

    val gone: BooleanArray by derivedStateOf {
        page.gone(editor.history.current.timeline)
    }

    val fillers: List<IntRange> by derivedStateOf { page.fillers(gone) }

    val pauses: List<IntRange> by derivedStateOf { page.pauses(gone) }

    val picked: List<IntRange> by derivedStateOf {
        when (suggestion) {
            Suggestion.FILLERS -> fillers.filter { it.first !in skipped }
            Suggestion.PAUSES -> pauses.filter { it.first !in skipped }
            null -> listOfNotNull(selection)
        }
    }

    val cuts: List<EditRange> by derivedStateOf { page.plan(picked, gone) }

    val seconds: Double by derivedStateOf {
        val project = editor.history.current
        project.timeline.outputDuration - project.cutting(cuts).timeline.outputDuration
    }

    val pickedWords: Int by derivedStateOf {
        picked.sumOf { run ->
            run.count { page.tokens[it].kind == PageToken.Kind.WORD && !gone[it] }
        }
    }

    val single: Int? by derivedStateOf {
        selection
            ?.filter { page.tokens[it].kind == PageToken.Kind.WORD && !gone[it] }
            ?.singleOrNull()
    }

    val done: Done? by derivedStateOf {
        applied?.takeIf { it.first === editor.history }?.second
    }

    val matches: List<IntRange> by derivedStateOf { query?.let(page::search).orEmpty() }

    val found: IntRange? by derivedStateOf { matches.getOrNull(match) }

    fun show(next: SpokenPage) {
        if (next.tokens.size != page.tokens.size) {
            suggestion = null
            skipped = emptySet()
            selection = null
            fixing = null
        }
        page = next
        match = match.coerceIn(0, (matches.size - 1).coerceAtLeast(0))
    }

    fun select(range: IntRange?) {
        stopTrying()
        suggestion = null
        skipped = emptySet()
        fixing = null
        selection = range
    }

    fun pick(next: Suggestion) {
        select(null)
        suggestion = next
    }

    fun clear() = select(null)

    /**
     * While a suggestion is up, a tap on one of its words leaves that word in, or takes it again.
     */
    fun toggle(token: Int): Boolean {
        val all =
            when (suggestion) {
                Suggestion.FILLERS -> fillers
                Suggestion.PAUSES -> pauses
                null -> return false
            }
        val run = all.firstOrNull { token in it } ?: return false
        stopTrying()
        skipped = if (run.first in skipped) skipped - run.first else skipped + run.first
        if (picked.isEmpty()) clear()
        return true
    }

    fun hear() {
        if (editor.isTrying) editor.stopTrying() else editor.tryCutting(cuts)
    }

    fun cut() {
        val ranges = cuts
        val saved = seconds
        val count = picked.size
        val from = suggestion
        if (ranges.isEmpty()) return
        editor.cut(ranges)
        applied = from?.let { editor.history to Done(it, count, saved) }
        selection = null
        suggestion = null
        skipped = emptySet()
    }

    fun bringBack(token: Int) {
        val run = page.goneRun(token, gone)
        select(null)
        editor.restore(page.restoring(run, gone))
    }

    fun undoSuggestion() {
        if (done != null) editor.undo()
    }

    fun search(text: String?) {
        if (query == null && text != null) clear()
        query = text
        val now = page.at(editor.playheadSource) ?: 0
        match = matches.indexOfFirst { it.first >= now }.coerceAtLeast(0)
    }

    fun nextMatch(step: Int) {
        if (matches.isNotEmpty()) match = (match + step).mod(matches.size)
    }

    fun beginFix() {
        editor.pause()
        fixing = single
    }

    fun cancelFix() {
        fixing = null
    }

    fun sameWords(token: Int): List<Int> = page.sameWords(token)

    fun fix(text: String, everywhere: Boolean) {
        val token = fixing ?: return
        val project = editor.history.current
        val fixes = page.fixing(token, text, everywhere, project.wordFixes)
        fixing = null
        selection = null
        if (fixes != project.wordFixes) editor.change(project.copy(wordFixes = fixes))
    }

    private fun stopTrying() {
        if (editor.isTrying) editor.stopTrying()
    }
}
