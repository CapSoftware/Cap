package so.cap.mobile.app

import android.os.Trace
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect

/** Marks the frame that first shows real content, so `perf` can time a screen from the tap. */
@Composable
fun ContentMark(name: String) {
    DisposableEffect(name) {
        Trace.beginSection("cap:$name")
        Trace.endSection()
        onDispose {}
    }
}
