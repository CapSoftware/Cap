package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import so.cap.kit.StudioProject
import so.cap.media.TrackFile
import so.cap.mobile.app.StudioProjects

/** A recording that was just made, for an editor that opens on it without reading anything. */
class StudioAhead(val project: StudioProject, val picture: OpeningPicture)

/** What the dial and the editor both call the picture that goes from one to the other. */
internal fun studioPictureKey(projectId: String) = "studio-picture-$projectId"

/** What an edit looks like at its start, there before anything of the recording is decoded. */
class OpeningPicture(val screen: StillFrame, val camera: ImageBitmap?) {
    companion object {
        /** Reads a file. Null until [keep] has made one for the start the edit has now. */
        fun read(projects: StudioProjects, project: StudioProject): OpeningPicture? {
            val screen = decode(file(projects, project, SCREEN)) ?: return null
            return OpeningPicture(
                StillFrame(screen, project.timeline.sourceTime(0.0)),
                decode(file(projects, project, CAMERA)),
            )
        }

        private val keeping = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        fun keepSoon(projects: StudioProjects, project: StudioProject) {
            keeping.launch { keep(projects, project) }
        }

        /**
         * Decodes the recording, unless the picture for this start is already there. One that is
         * still [beingWritten] can't be opened, so a finished copy of its beginning is.
         */
        @Synchronized
        fun keep(
            projects: StudioProjects,
            project: StudioProject,
            beingWritten: Boolean = false,
        ) {
            val screen = file(projects, project, SCREEN)
            if (screen.isFile || !projects.directory(project.id).isDirectory) return
            val start = project.timeline.sourceTime(0.0)
            projects.opening(project.id).deleteRecursively()
            fun still(video: File, time: Double) =
                if (beingWritten) pictureOfBeginning(video, File(screen.path + ".part"), time)
                else picture(video, time)
            project.recording.cameraTime(start)?.let { time ->
                still(projects.camera(project.id), time)?.let {
                    write(it, file(projects, project, CAMERA))
                }
            }
            // Last, because it says that both are there.
            still(projects.screen(project.id), start)?.let { write(it, screen) }
        }

        private fun file(projects: StudioProjects, project: StudioProject, track: String): File {
            val start = (project.timeline.sourceTime(0.0) * MICROS).roundToLong()
            return File(projects.opening(project.id), "$track-$start.jpg")
        }

        private fun decode(file: File): ImageBitmap? =
            BitmapFactory.decodeFile(file.path)?.asImageBitmap()

        private fun pictureOfBeginning(video: File, copy: File, time: Double): Bitmap? =
            try {
                copy.parentFile?.mkdirs()
                video.inputStream().use { from ->
                    FileOutputStream(copy).use { to -> copyBeginning(from, to) }
                }
                TrackFile.finish(copy)
                picture(copy, time)
            } catch (_: IOException) {
                null
            } finally {
                copy.delete()
            }

        private fun copyBeginning(from: InputStream, to: OutputStream) {
            val buffer = ByteArray(BUFFER)
            var left = BEGINNING
            while (left > 0) {
                val read = from.read(buffer, 0, minOf(left, BUFFER))
                if (read < 0) return
                to.write(buffer, 0, read)
                left -= read
            }
        }

        private fun picture(video: File, time: Double): Bitmap? {
            val frames = SharpFrames.open(video) ?: return null
            return try {
                frames.at(time, STILL_LONG_EDGE)?.asAndroidBitmap()
            } catch (_: RuntimeException) {
                null
            } finally {
                frames.release()
            }
        }

        private fun write(picture: Bitmap, file: File) {
            val next = File(file.path + ".next")
            try {
                file.parentFile?.mkdirs()
                FileOutputStream(next).use {
                    picture.compress(Bitmap.CompressFormat.JPEG, QUALITY, it)
                }
                next.renameTo(file)
            } catch (_: IOException) {
                next.delete()
            }
        }

        private const val SCREEN = "screen"
        private const val CAMERA = "camera"
        private const val QUALITY = 90
        private const val MICROS = 1_000_000
        private const val BUFFER = 1 shl 16

        // The recorder writes about a second at a time, and at its best quality one is less.
        private const val BEGINNING = 6_000_000
    }
}
