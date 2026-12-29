package so.cap.mobile.features.studio

import android.content.Context
import androidx.annotation.OptIn
import androidx.media3.common.GlTextureInfo
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.FrameCache
import androidx.media3.effect.GlEffect
import androidx.media3.effect.GlShaderProgram
import kotlin.math.ceil
import kotlin.math.roundToLong
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.StudioProject

@OptIn(UnstableApi::class)
internal class CaptionTiming(track: CaptionTrack, project: StudioProject, composited: Boolean) :
    GlEffect {
    private val endsUs =
        project.clips.runningFold(0L) { total, clip ->
            total + ((clip.end * 1000).roundToLong() - (clip.start * 1000).roundToLong()) * 1000
        }
    val durationUs = endsUs.last()
    private val streamEndsUs = if (composited) listOf(durationUs) else endsUs
    private val cuesUs = buildSet {
        for (page in track.pages) {
            add(page.start)
            if (project.captions.style != CaptionStyle.MINIMAL) {
                for (word in page.words) add(word.start)
            }
            add(page.end)
        }
    }
        .map { ceil(it * 1_000_000).toLong() }
        .sorted()

    override fun toGlShaderProgram(context: Context, useHdr: Boolean): GlShaderProgram =
        CaptionFrames(FrameCache(2).toGlShaderProgram(context, useHdr), cuesUs, streamEndsUs)
}

@OptIn(UnstableApi::class)
private class CaptionFrames(
    private val cache: GlShaderProgram,
    private val cuesUs: List<Long>,
    private val streamEndsUs: List<Long>,
) : GlShaderProgram by cache, GlShaderProgram.OutputListener {
    private class Frame(val texture: GlTextureInfo, val timeUs: Long)

    private lateinit var output: GlShaderProgram.OutputListener
    private var held: Frame? = null
    private var next: Frame? = null
    private var inUse = false
    private var ending = false
    private var cue = 0
    private var lastUs = 0L

    override fun setOutputListener(listener: GlShaderProgram.OutputListener) {
        output = listener
        cache.setOutputListener(this)
    }

    override fun onOutputFrameAvailable(texture: GlTextureInfo, presentationTimeUs: Long) {
        next = Frame(texture, presentationTimeUs)
        advance()
    }

    override fun onCurrentOutputStreamEnded() {
        ending = true
        advance()
    }

    override fun releaseOutputFrame(outputTexture: GlTextureInfo) {
        if (held?.texture?.texId != outputTexture.texId) return
        inUse = false
        advance()
    }

    override fun flush() {
        reset()
        cache.flush()
    }

    override fun release() {
        reset()
        cache.release()
    }

    private fun reset() {
        held = null
        next = null
        inUse = false
        ending = false
        cue = 0
    }

    private fun advance() {
        if (inUse || (next == null && !ending)) return
        val current = held
        val upcoming = next
        if (current != null) {
            val endUs =
                upcoming?.timeUs ?: streamEndsUs.firstOrNull { it > current.timeUs } ?: lastUs
            while (cue < cuesUs.size && cuesUs[cue] <= lastUs) cue++
            if (cue < cuesUs.size) {
                val timeUs = maxOf(cuesUs[cue], lastUs + MIN_MP4_SAMPLE_US)
                if (timeUs <= endUs - MIN_MP4_SAMPLE_US) {
                    present(current, timeUs)
                    return
                }
            }
        }
        held = upcoming
        next = null
        inUse = upcoming != null
        if (current != null) cache.releaseOutputFrame(current.texture)
        if (upcoming != null) {
            present(upcoming, upcoming.timeUs)
        } else {
            ending = false
            output.onCurrentOutputStreamEnded()
        }
    }

    private fun present(frame: Frame, timeUs: Long) {
        lastUs = timeUs
        inUse = true
        output.onOutputFrameAvailable(frame.texture, timeUs)
    }

    private companion object {
        const val MIN_MP4_SAMPLE_US = (1_000_000L + 90_000 - 1) / 90_000
    }
}
