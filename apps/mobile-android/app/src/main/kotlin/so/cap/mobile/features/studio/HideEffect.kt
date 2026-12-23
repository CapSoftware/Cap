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
import so.cap.kit.HiddenArea
import so.cap.kit.HideCover
import so.cap.kit.Hiding
import so.cap.kit.StudioProject
import so.cap.kit.onWholeFrames

/**
 * Hides a project's private areas. It belongs first in the chain, on the recording's own pixels,
 * so zooming, framing and the background all happen to an already covered picture.
 */
@OptIn(UnstableApi::class)
internal class HideEffect(private val covers: (timeUs: Long) -> List<HideCover>) : GlEffect {
    override fun toGlShaderProgram(context: Context, useHdr: Boolean): BaseGlShaderProgram =
        HideProgram(useHdr, covers)

    companion object {
        /** For an export of [screen], whose frames are timed along the finished edit. */
        fun of(project: StudioProject, screen: File): HideEffect? {
            if (project.hidden.isEmpty()) return null
            val covered = project.copy(hidden = project.hidden.onWholeFrames(screen))
            return HideEffect { timeUs -> Hiding.covers(covered, timeUs / 1_000_000.0) }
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
