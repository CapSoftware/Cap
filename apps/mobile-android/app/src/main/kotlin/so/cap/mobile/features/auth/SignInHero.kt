package so.cap.mobile.features.auth

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

private val SignInSky =
    SkyScene(
        width = 412f,
        height = 610f,
        skyStop = 0.40f,
        paleStop = 0.78f,
        ringCentreY = 236f,
        ringRadii = listOf(92f, 150f, 232f, 340f),
        clouds =
            listOf(
                SkyCloud(
                    left = 26f,
                    top = 84f,
                    blur = 8f,
                    alpha = 0.85f,
                    puffs = listOf(SkyPuff(0f, 22f, 150f, 34f), SkyPuff(34f, 0f, 62f, 56f)),
                ),
                SkyCloud(
                    left = 248f,
                    top = 268f,
                    blur = 9f,
                    puffs =
                        listOf(
                            SkyPuff(10f, 70f, 230f, 54f, CLOUD_SHADE),
                            SkyPuff(20f, 44f, 84f, 80f),
                            SkyPuff(78f, 0f, 120f, 120f),
                        ),
                ),
                SkyCloud(
                    left = -104f,
                    top = 338f,
                    blur = 10f,
                    puffs =
                        listOf(
                            SkyPuff(20f, 104f, 340f, 86f, CLOUD_SHADE),
                            SkyPuff(44f, 62f, 130f, 128f),
                            SkyPuff(132f, 8f, 172f, 172f),
                            SkyPuff(252f, 74f, 108f, 108f),
                        ),
                ),
                SkyCloud(
                    left = -60f,
                    top = 486f,
                    blur = 14f,
                    meetsLightPage = true,
                    puffs =
                        listOf(
                            SkyPuff(0f, 60f, 532f, 110f, CLOUD_BASE, rounded = false),
                            SkyPuff(10f, 24f, 150f, 130f),
                            SkyPuff(120f, 40f, 170f, 130f),
                            SkyPuff(250f, 10f, 160f, 150f),
                            SkyPuff(380f, 36f, 140f, 130f),
                        ),
                ),
            ),
        fadeFrom = 0.80f,
        logoTop = 188f,
        logoSize = 96f,
    )

@Composable
fun SignInHero(modifier: Modifier = Modifier, topInset: Dp = 0.dp) {
    SkyHero(SignInSky, modifier, topInset)
}
