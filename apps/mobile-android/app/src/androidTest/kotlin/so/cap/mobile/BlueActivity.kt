package so.cap.mobile

import android.app.Activity
import android.graphics.Color
import android.os.Bundle
import androidx.core.graphics.drawable.toDrawable

class BlueActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.setBackgroundDrawable(Color.BLUE.toDrawable())
    }
}
