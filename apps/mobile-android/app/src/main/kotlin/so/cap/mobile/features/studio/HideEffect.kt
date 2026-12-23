package so.cap.mobile.features.studio

import android.content.Context
import androidx.annotation.OptIn
import androidx.media3.common.VideoFrameProcessingException
import androidx.media3.common.util.GlUtil
import androidx.media3.common.util.Size
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.BaseGlShaderProgram
import androidx.media3.effect.GlEffect
import java.io.File
import kotlin.math.roundToLong
import so.cap.kit.ExportFrame
import so.cap.kit.HiddenArea
import so.cap.kit.HideCover
import so.cap.kit.Hiding
import so.cap.kit.SampleTimes
import so.cap.kit.StudioProject
import so.cap.kit.onWholeFrames

/**
 * Hides a project's private areas. It belongs first in the chain, on the recording's own pixels, so
 * zooming, framing and the background all happen to an already covered picture.
 */
@OptIn(UnstableApi::class)
internal class HideEffect(private val covers: (timeUs: Long) -> List<HideCover>) : GlEffect {
    override fun toGlShaderProgram(context: Context, useHdr: Boolean): BaseGlShaderProgram =
        HideProgram(useHdr, covers)
}

/**
 * Hides a project's private areas in an export. What is covered depends only on which recorded
 * picture is on show, so cuts, clip speed and pictures drawn again can't move a cover off it.
 */
internal class HiddenPictures
private constructor(private val areas: List<HiddenArea>, private val samples: SampleTimes) :
    PictureEffect {
    private var shader: HideShader? = null

    private fun covers(shot: ExportFrame): List<HideCover> {
        val time = samples.times[shot.screen] / 1_000_000.0
        return Hiding.covers(areas, time, time)
    }

    override fun active(shot: ExportFrame): Boolean = covers(shot).isNotEmpty()

    override fun draw(picture: Int, width: Int, height: Int, shot: ExportFrame) {
        val drawn = shader ?: HideShader().also { shader = it }
        drawn.draw(picture, width, height, false, covers(shot))
    }

    override fun release() {
        shader?.release()
        shader = null
    }

    companion object {
        fun of(project: StudioProject, samples: SampleTimes): HiddenPictures? {
            if (project.hidden.isEmpty()) return null
            val whole =
                project.hidden.onWholeFrames { time ->
                    samples.times[samples.showing((time * 1_000_000).roundToLong())] / 1_000_000.0
                }
            return HiddenPictures(whole, samples)
        }
    }
}

/** The recorded frames each area has to cover, down to the one already on show when it starts. */
internal fun List<HiddenArea>.onWholeFrames(screen: File): List<HiddenArea> =
    if (isEmpty()) this else FrameTimes.open(screen).use { times -> onWholeFrames(times::shownAt) }

@OptIn(UnstableApi::class)
private class HideProgram(useHdr: Boolean, private val covers: (Long) -> List<HideCover>) :
    BaseGlShaderProgram(useHdr, 1) {
    private val shader =
        try {
            HideShader()
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure)
        }
    private var width = 0
    private var height = 0

    override fun configure(inputWidth: Int, inputHeight: Int): Size {
        width = inputWidth
        height = inputHeight
        return Size(inputWidth, inputHeight)
    }

    override fun drawFrame(inputTexId: Int, presentationTimeUs: Long) {
        try {
            shader.draw(inputTexId, width, height, false, covers(presentationTimeUs))
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure, presentationTimeUs)
        }
    }

    override fun release() {
        super.release()
        try {
            shader.release()
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure)
        }
    }
}
