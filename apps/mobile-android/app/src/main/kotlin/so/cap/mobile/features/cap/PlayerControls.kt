package so.cap.mobile.features.cap

import androidx.annotation.OptIn
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface

@OptIn(UnstableApi::class)
@Composable
fun CapPlayerSurface(player: CapPlayer, modifier: Modifier = Modifier) {
    DisposableEffect(player) {
        player.presentations += 1
        onDispose {
            player.presentations -= 1
            if (player.presentations == 0) player.player.pause()
        }
    }
    Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        PlayerSurface(
            player = player.player,
            modifier = Modifier.aspectRatio(player.videoAspect).clearAndSetSemantics {},
        )
    }
}
