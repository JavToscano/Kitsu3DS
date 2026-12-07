package org.kitsu3ds.app

import android.app.Presentation
import android.view.Window
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import android.content.Context
import android.hardware.display.DisplayManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Display
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.setViewTreeLifecycleOwner
import androidx.lifecycle.setViewTreeViewModelStoreOwner
import androidx.savedstate.setViewTreeSavedStateRegistryOwner

/**
 * The window on the second display of a two-screen device. It draws with Compose like the
 * activity does and hands controller input to the same place.
 */
class SecondWindow(
    private val activity: ComponentActivity,
    display: Display,
    private val state: AppState,
    private val content: @Composable () -> Unit,
) : Presentation(activity, display) {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val view = ComposeView(context)
        // Compose looks these owners up from the window's root; a dialog has none of its own.
        window?.decorView?.let { root ->
            root.setViewTreeLifecycleOwner(activity)
            root.setViewTreeViewModelStoreOwner(activity)
            root.setViewTreeSavedStateRegistryOwner(activity)
        }
        view.setContent {
            val playing = state.session != null
            LaunchedEffect(playing) { window?.let { immerse(it, playing) } }
            content()
        }
        setContentView(view)
        setCancelable(false)
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean = state.onKey(event) || super.dispatchKeyEvent(event)

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        state.onMotion(event) || super.dispatchGenericMotionEvent(event)
}

/** Finds the second display and keeps a [SecondWindow] on it while the activity is in front. */
class SecondDisplay(
    private val activity: ComponentActivity,
    private val state: AppState,
    private val content: @Composable () -> Unit,
) : DisplayManager.DisplayListener {
    private val manager = activity.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager
    private var window: SecondWindow? = null
    private val handler = Handler(Looper.getMainLooper())
    private var started = false
    private var retries = 0

    fun start() {
        started = true
        retries = 0
        manager.registerDisplayListener(this, null)
        update()
    }

    fun stop() {
        started = false
        handler.removeCallbacksAndMessages(null)
        manager.unregisterDisplayListener(this)
        window?.dismiss()
        window = null
        state.secondDisplay = false
    }

    private fun update() {
        val own = activity.display?.displayId ?: Display.DEFAULT_DISPLAY
        val other = manager.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION).firstOrNull { it.displayId != own }
            ?: manager.displays.firstOrNull { it.displayId != own && it.flags and Display.FLAG_PRIVATE == 0 && it.state != Display.STATE_OFF }
        if (other?.displayId == window?.display?.displayId) return
        window?.dismiss()
        window = other?.let { display ->
            // A display that goes away between the query and the window is just "no display".
            runCatching { SecondWindow(activity, display, state, content).also { it.show() } }.getOrNull()
        }
        state.secondDisplay = window != null
        // The system refuses the window for a moment after the activity moved between
        // displays; ask again a few times before settling for one screen.
        if (other != null && window == null && started && retries < RETRIES) {
            retries++
            handler.postDelayed(::update, RETRY_MS)
        } else if (window != null) {
            retries = 0
        }
    }

    override fun onDisplayAdded(displayId: Int) = update()
    override fun onDisplayRemoved(displayId: Int) = update()
    private companion object {
        const val RETRIES = 6
        const val RETRY_MS = 500L
    }

    override fun onDisplayChanged(displayId: Int) = Unit
}

/**
 * Hides the status and navigation bars of [window] while a game runs, so the game's screen gets
 * the whole display; a swipe from an edge brings them back for a moment.
 */
fun immerse(window: Window, on: Boolean) {
    val bars = WindowCompat.getInsetsController(window, window.decorView)
    bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    if (on) bars.hide(WindowInsetsCompat.Type.systemBars()) else bars.show(WindowInsetsCompat.Type.systemBars())
}

/** The upper screen of a two-screen device: the selected game, or the game's top screen. */
@Composable
fun UpperScreen(state: AppState) {
    val session = state.session
    if (session != null) {
        // With another layout chosen than one screen per display, the game is all here.
        if (state.layout(state.port(session.port.dir) ?: session.port) != ScreenLayout.TwoDisplays) {
            Box(Modifier.fillMaxSize().ground()) { PlayScreen(state, session) }
            return
        }
        Box(Modifier.fillMaxSize().background(Color.Black), contentAlignment = Alignment.Center) {
            GameScreen(session, if (state.swapScreens) 1 else 0, Modifier.aspectRatio(if (state.swapScreens) 320f / 240f else 400f / 240f))
        }
        return
    }
    val port = state.port(state.selected) ?: state.ports.firstOrNull()
    Box(Modifier.fillMaxSize().ground().padding(24.dp)) {
        if (port == null) {
            Column(Modifier.align(Alignment.Center), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                FoxMark(48.dp)
                Label("Kitsu3DS", size = 25.sp, weight = FontWeight.ExtraBold)
                Label("Genera tu primer port desde la pestaña Ports.", color = Ink.Soft)
            }
            return@Box
        }
        var settings by rememberSaveable(port.dir) { mutableStateOf(false) }
        var managing by rememberSaveable(port.dir) { mutableStateOf(false) }
        val slots = remember(port.dir, state.revision, state.session) { port.slots() }
        val latest = slots.maxByOrNull { it.savedAt }
        val details: @Composable (Modifier) -> Unit = { modifier ->
            Column(modifier, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FoxMark(24.dp)
                    Label("Seleccionado", size = 12.sp, color = Ink.Soft)
                }
                Label(port.title, size = 25.sp, weight = FontWeight.ExtraBold, maxLines = 2)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    PortPill(port)
                    Pill(rendererName(port.settings), Tone.Accent)
                    Pill(state.layout(port).label, Tone.Neutral)
                }
                if (settings) {
                    Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                        GameSettings(state, port, slots, managing) { managing = !managing }
                    }
                } else {
                    Label(
                        listOfNotNull(port.publisher, port.region).joinToString(" · ") +
                            (latest?.let { ". Último estado guardado ${ago(it.savedAt)}." } ?: ". Sin estados guardados.") +
                            if (state.layout(port) == ScreenLayout.TwoDisplays) " Cada pantalla del juego se envía a su display." else "",
                        color = Ink.Soft,
                    )
                    Spacer(Modifier.weight(1f))
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    PrimaryButton(if (state.starting) "Cargando…" else if (latest != null) "Reanudar" else "Jugar", icon = Icons.Play, enabled = !state.starting) { state.play(port, latest) }
                    OutlineButton(if (settings) "Cerrar ajustes" else "Ajustes del juego") { settings = !settings }
                }
            }
        }
        // A wide display puts the cover beside the details; an upright one (a phone used as
        // the upper screen) puts it above them.
        BoxWithConstraints(Modifier.fillMaxSize()) {
            if (maxWidth >= maxHeight) {
                Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                    Cover(port, Modifier.fillMaxHeight(0.6f).aspectRatio(port.coverAspect), RoundedCornerShape(20.dp), 40.sp)
                    details(Modifier.weight(1f).fillMaxHeight())
                }
            } else {
                Column(Modifier.fillMaxSize().systemBarsPadding(), verticalArrangement = Arrangement.spacedBy(24.dp)) {
                    Cover(port, Modifier.fillMaxWidth(0.6f).aspectRatio(port.coverAspect), RoundedCornerShape(20.dp), 40.sp)
                    details(Modifier.weight(1f).fillMaxWidth())
                }
            }
        }
    }
}

/** The lower, touch screen of a two-screen device: the library, or the game's touch screen. */
@Composable
fun LowerScreen(state: AppState, actions: Actions) {
    val session = state.session
    if (session != null) {
        val port = state.port(session.port.dir) ?: session.port
        if (state.layout(port) != ScreenLayout.TwoDisplays) {
            Box(Modifier.fillMaxSize().ground(), contentAlignment = Alignment.Center) {
                Label("El juego se muestra en la otra pantalla (${state.layout(port).label.lowercase()}).", color = Ink.Soft)
            }
            return
        }
        val status = rememberStatus(state, session)
        var menu by remember(session) { mutableStateOf(false) }
        DisposableEffect(session, menu) {
            session.setPaused(menu)
            onDispose { }
        }
        Box(Modifier.fillMaxSize().ground()) {
            Column(Modifier.fillMaxSize().padding(start = 12.dp, end = 12.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                GameToolbar(state, session, wide = true, onMenu = { menu = true }) { state.swapScreens = !state.swapScreens }
                statusLine(status)?.let { Label(it, size = 12.sp, color = Ink.Soft) }
                Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                    val screen = if (state.swapScreens) 0 else 1
                    Box(Modifier.aspectRatio(if (screen == 0) 400f / 240f else 320f / 240f).background(Ink.Screen, RoundedCornerShape(14.dp))) {
                        GameScreen(session, screen, Modifier.fillMaxSize())
                    }
                }
            }
            if (state.showTouchControls(port)) SidewaysControls(session)
            if (menu) PauseMenu(state, session) { menu = false }
            status.keyboard?.let { KeyboardDialog(session, it) }
        }
        return
    }
    var query by rememberSaveable { mutableStateOf("") }
    var filter by rememberSaveable { mutableStateOf(Filter.All) }
    Column(Modifier.fillMaxSize().ground().padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        when (state.tab) {
            Tab.Library -> {
                SearchField(query, { query = it }, Modifier.fillMaxWidth())
                FilterBar(filter, { filter = it }, Modifier.fillMaxWidth())
                val ports = shown(state.ports, query, filter)
                if (ports.isEmpty()) {
                    Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                        Label(if (state.ports.isEmpty()) "Tu biblioteca está vacía. Genera un port en Ports." else "Ningún juego coincide.", color = Ink.Soft)
                    }
                } else {
                    LazyVerticalGrid(GridCells.Fixed(4), Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        items(ports, key = { it.dir.path }) { port ->
                            val chosen = (state.selected ?: state.ports.firstOrNull()?.dir) == port.dir
                            Card(
                                Modifier.pressable(RoundedCornerShape(20.dp)) {
                                    // The first press selects; pressing the selected game plays it.
                                    if (chosen) state.play(port, port.latestSlot()) else state.selected = port.dir
                                },
                                selected = chosen,
                            ) {
                                Cover(port, Modifier.fillMaxWidth().aspectRatio(port.coverAspect), textSize = 20.sp)
                                Label(port.title, Modifier.padding(8.dp), size = 12.sp, weight = FontWeight.SemiBold, maxLines = 1)
                            }
                        }
                    }
                }
            }
            Tab.Ports -> Box(Modifier.weight(1f)) { PortsScreen(state, actions) }
            Tab.Settings -> Box(Modifier.weight(1f)) { SettingsScreen(state, actions) }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            for (tab in Tab.entries) {
                val chosen = state.tab == tab
                val shape = RoundedCornerShape(14.dp)
                Box(
                    Modifier.weight(1f).height(44.dp).then(if (chosen) Modifier.background(Ink.AccentTint, shape) else Modifier).pressable(shape) { state.tab = tab },
                    contentAlignment = Alignment.Center,
                ) { Label(tab.label, weight = if (chosen) FontWeight.SemiBold else FontWeight.Medium, color = if (chosen) Ink.AccentInk else Ink.Soft) }
            }
        }
    }
}
