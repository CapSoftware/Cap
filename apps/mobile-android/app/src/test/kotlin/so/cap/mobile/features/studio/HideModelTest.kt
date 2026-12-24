package so.cap.mobile.features.studio

import java.io.IOException
import kotlin.random.Random
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.HideBox
import so.cap.kit.HideFrames
import so.cap.kit.HideStyle
import so.cap.kit.LumaFrame
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack

class HideModelTest {
    private val box = HideBox(0.25, 0.5, 0.5, 0.1)
    private var unreadable = false
    private lateinit var editor: StudioEditorModel

    /** Two seconds of a page that moves up by a pixel in every frame. */
    private val scrolling = HideFrames { from, to, backwards, each ->
        if (unreadable) throw IOException("gone")
        val page = Random(4).nextBytes(WIDTH * (HEIGHT + FRAMES))
        val frames =
            List(FRAMES) { index ->
                LumaFrame(
                    index / 30.0,
                    WIDTH,
                    HEIGHT,
                    page.copyOfRange(index * WIDTH, (index + HEIGHT) * WIDTH),
                )
            }
        val wanted = frames.filter { it.time > from - 0.02 && it.time < to + 0.02 }
        for (frame in if (backwards) wanted.reversed() else wanted) if (!each(frame)) break
    }

    private fun hiding(test: suspend CoroutineScope.(HideModel) -> Unit) = runBlocking {
        val project =
            StudioProject(
                id = "p",
                title = "Studio Recording",
                createdAt = 0,
                recording = StudioRecording(DURATION, StudioTrack(1080, 2340)),
            )
        editor = StudioEditorModel(project, this) {}
        editor.choose(StudioEditorModel.Tool.HIDE)
        test(HideModel(editor, scrolling, this))
    }

    @Test
    fun aDrawnBoxIsPickedFollowedAndUndoneInOneStep() = hiding { hide ->
        hide.draw(HideBox(0.25, 0.5, 0.1, 0.02))
        hide.draw(box)
        hide.finish()
        hide.followed()
        val area = hide.areas.single()
        assertEquals(area, hide.current)
        assertFalse(area.needsFollowing)
        assertEquals(box.y - 1.0 * (FRAMES - 1) / HEIGHT, area.boxAt(DURATION).y, 0.02)
        assertNull(editor.hideHints.following)
        editor.undo()
        assertTrue(hide.areas.isEmpty())
        assertNull(hide.current)
        assertFalse(editor.canUndo)
    }

    @Test
    fun whatShowedForAMomentBeforeTheBoxIsHiddenTooInTheSameStep() = hiding { hide ->
        editor.seek(0.4)
        hide.hide(box)
        hide.followed()
        hide.lookedBack()
        assertEquals(0.0, hide.areas.single().start, 0.05)
        assertTrue(editor.hideHints.earlier.isEmpty())
        editor.undo()
        assertFalse(editor.canUndo)
    }

    @Test
    fun whatShowedForLongerIsOfferedOnTheTimeline() = hiding { hide ->
        editor.seek(1.5)
        hide.hide(box)
        hide.followed()
        hide.lookedBack()
        val area = hide.areas.single()
        assertEquals(1.5, area.start, 0.001)
        assertEquals(0.0, checkNotNull(editor.hideHints.earlier[area.id]).from, 0.05)
    }

    @Test
    fun movingABoxWhileItIsFollowedStartsAgainFromTheNewPlace() = hiding { hide ->
        hide.hide(box)
        val id = hide.areas.single().id
        hide.move(id, box.copy(y = 0.3))
        assertNull(editor.hideHints.following)
        hide.finish()
        hide.followed()
        assertEquals(0.3, hide.areas.single().boxAt(0.0).y, 0.001)
        assertEquals(0.3 - 1.0 * (FRAMES - 1) / HEIGHT, hide.areas.single().boxAt(DURATION).y, 0.02)
    }

    @Test
    fun aRecordingThatCannotBeReadKeepsTheBoxWhereItWasDrawnAndSaysSo() = hiding { hide ->
        unreadable = true
        hide.hide(box)
        hide.followed()
        val area = hide.areas.single()
        assertTrue(hide.couldNotFollow(area))
        assertEquals(box, area.boxAt(DURATION))
    }

    @Test
    fun theNextBoxLooksLikeTheLastOne() = hiding { hide ->
        hide.hide(box)
        val first = hide.areas.single().id
        hide.restyle(first, HideStyle.SOLID)
        hide.recolour(first, Rgb(255, 255, 255))
        hide.hide(box.copy(y = 0.1))
        hide.followed()
        val second = hide.areas.last()
        assertEquals(HideStyle.SOLID, second.style)
        assertEquals(Rgb(255, 255, 255), second.color)
        hide.remove(first)
        assertEquals(listOf(second.id), hide.areas.map { it.id })
        assertNull(hide.current)
    }

    @Test
    fun pickingAnAreaOnTheTimelineOpensHideAndClosingItPutsItDown() = hiding { hide ->
        hide.hide(box)
        hide.followed()
        editor.closePanel()
        assertEquals(TimelineSelection.Nothing, editor.selection)
        editor.select(TimelineSelection.Hidden(0))
        assertEquals(StudioEditorModel.Tool.HIDE, editor.tool)
        assertEquals(hide.areas.single(), hide.current)
        editor.select(TimelineSelection.Clip(0))
        assertNull(editor.tool)
        assertNull(hide.current)
    }

    private companion object {
        const val WIDTH = 90
        const val HEIGHT = 200
        const val FRAMES = 60
        const val DURATION = 2.0
    }
}
