package org.kitsu3ds.app

import android.app.ActivityOptions
import android.content.Intent
import android.os.Bundle
import android.view.Display
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier

class MainActivity : ComponentActivity() {
    private lateinit var state: AppState
    private lateinit var second: SecondDisplay
    private lateinit var actions: Actions

    /** Set when this instance only hands over to one on the main display. */
    private var handedOver = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // The system only lets a second window go on a display other than the main one, so
        // the activity itself has to be on the main one. Started elsewhere (from the lower
        // screen's launcher on a two-screen device), it starts itself again there, once.
        val shown = display?.displayId ?: Display.DEFAULT_DISPLAY
        if (shown != Display.DEFAULT_DISPLAY && !intent.getBooleanExtra(MOVED, false)) {
            handedOver = true
            val again = Intent(this, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
                .putExtra(MOVED, true)
            val moved = runCatching {
                startActivity(again, ActivityOptions.makeBasic().setLaunchDisplayId(Display.DEFAULT_DISPLAY).toBundle())
            }.isSuccess
            if (moved) {
                finish()
                return
            }
            handedOver = false
        }
        state = AppState(applicationContext)
        val rom = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri -> uri?.let(state::generate) }
        val font = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri -> uri?.let(state::importFont) }
        actions = Actions(pickRom = { rom.launch(arrayOf("*/*")) }, pickFont = { font.launch(arrayOf("*/*")) })
        second = SecondDisplay(this, state) {
            // The other half of what the activity shows.
            Box(Modifier.fillMaxSize()) {
                if (state.swapDisplays) UpperScreen(state) else LowerScreen(state, actions)
                Overlays(state)
            }
        }
        setContent { Root() }
    }

    @Composable
    private fun Root() {
        val session = state.session
        // The screen stays on while a game runs.
        // So does it while a port is generated: that takes minutes, and a device asleep works slower.
        val generating = state.generation?.running == true
        LaunchedEffect(session != null, generating) {
            if (session != null || generating) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            immerse(window, session != null)
        }
        BackHandler(enabled = session != null || state.detail != null || state.question != null || state.message != null) {
            when {
                state.question != null -> state.question = null
                state.message != null -> state.message = null
                session != null -> state.stop()
                else -> state.detail = null
            }
        }
        Box(Modifier.fillMaxSize().ground().safeDrawingPadding()) {
            when {
                // Two screens: this window is one half, the second display the other.
                state.secondDisplay -> if (state.swapDisplays) LowerScreen(state, actions) else UpperScreen(state)
                session != null -> PlayScreen(state, session)
                else -> Home(state, actions)
            }
            Inserting(state)
            if (!state.secondDisplay || state.swapDisplays) Overlays(state)
        }
    }

    override fun onStart() {
        super.onStart()
        if (handedOver) return
        state.refresh()
        second.start()
        state.session?.setPaused(false)
    }

    override fun onStop() {
        // Out of sight: the game waits, and the second display is given back.
        if (handedOver) return super.onStop()
        state.session?.setPaused(true)
        second.stop()
        super.onStop()
    }

    override fun onDestroy() {
        if (isFinishing && !handedOver) state.stop()
        super.onDestroy()
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean = (!handedOver && state.onKey(event)) || super.dispatchKeyEvent(event)

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        (!handedOver && state.onMotion(event)) || super.dispatchGenericMotionEvent(event)

    private companion object {
        const val MOVED = "org.kitsu3ds.app.MOVED"
    }
}
