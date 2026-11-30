package so.cap.mobile.designsystem

import org.junit.Assert.assertEquals
import org.junit.Test

class CapThumbnailTest {
    @Test
    fun thumbnailBucketRoundsTheWidthUpToTheNext160Pixels() {
        assertEquals(960, thumbnailBucket(960f))
        assertEquals(1120, thumbnailBucket(961f))
        assertEquals(1120, thumbnailBucket(1080f))
    }

    @Test
    fun thumbnailBucketIsNeverBelow320Pixels() {
        assertEquals(320, thumbnailBucket(0f))
        assertEquals(320, thumbnailBucket(116f))
        assertEquals(480, thumbnailBucket(321f))
    }
}
