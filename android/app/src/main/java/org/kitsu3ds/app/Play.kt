package org.kitsu3ds.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.delay
import kotlin.math.abs
import kotlin.math.hypot

/**
 * One screen of the running game: redraws itself every display frame with the latest image,
 * keeping the screen's proportions, and (for the bottom screen) turns touches into the
 * console's touch-screen coordinates.
 */
@SuppressLint("ViewConstructor")
class ScreenView(context: Context, private val session: GameSession, private val screen: Int) : View(context) {
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val area = RectF()
    private val black = Paint().apply { color = 0xFF000000.toInt() }

    override fun onDraw(canvas: Canvas) {
        val bitmap = session.frame(screen)
        // Only this view's own rectangle: inside Compose nothing clips the canvas to it, and
        // filling the canvas would paint over the rest of the window.
        canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), black)
        if (bitmap != null && width > 0 && height > 0) {
            val scale = minOf(width / bitmap.width.toFloat(), height / bitmap.height.toFloat())
            val (w, h) = bitmap.width * scale to bitmap.height * scale
            area.set((width - w) / 2, (height - h) / 2, (width + w) / 2, (height + h) / 2)
            canvas.drawBitmap(bitmap, null, area, paint)
        }
        postInvalidateOnAnimation()
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (screen != 1) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE -> {
                if (area.width() <= 0) return true
                val x = ((event.x - area.left) / area.width() * 320).toInt()
                val y = ((event.y - area.top) / area.height() * 240).toInt()
                session.setTouch(if (x in 0..319 && y in 0..239) x to y else null)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> session.setTouch(null)
        }
        return true
    }
}

/**
 * One screen of the running game drawn by the graphics card straight on this view's surface
 * (the core keeps the screen's proportions), with the same touch handling as [ScreenView].
 */
@SuppressLint("ViewConstructor")
class DirectScreenView(context: Context, private val session: GameSession, private val screen: Int) :
    SurfaceView(context), SurfaceHolder.Callback {
    init {
        holder.addCallback(this)
    }

    override fun surfaceCreated(holder: SurfaceHolder) {}

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        session.attach(screen, this, holder.surface)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        session.detach(screen, this)
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (screen != 1) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE -> {
                if (width <= 0 || height <= 0) return true
                // The largest 4:3 rectangle, centred: where the core draws the touch screen.
                val scale = minOf(width / 320f, height / 240f)
                val x = ((event.x - (width - 320 * scale) / 2) / scale).toInt()
                val y = ((event.y - (height - 240 * scale) / 2) / scale).toInt()
                session.setTouch(if (x in 0..319 && y in 0..239) x to y else null)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> session.setTouch(null)
        }
        return true
    }
}

/** A screen of the game in a layout; `screen` is 0 for the top one and 1 for the touch one. */
@Composable
fun GameScreen(session: GameSession, screen: Int, modifier: Modifier = Modifier) {
    AndroidView(
        factory = { if (session.direct) DirectScreenView(it, session, screen) else ScreenView(it, session, screen) },
        modifier = modifier.semantics {
            contentDescription = if (screen == 0) "Pantalla superior del juego" else "Pantalla táctil del juego"
        },
    )
}

/** What the session reports, read twice a second while a game is on screen. */
@Composable
fun rememberStatus(state: AppState, session: GameSession): SessionStatus {
    var status by remember(session) { mutableStateOf(SessionStatus()) }
    var notice by remember(session) { mutableStateOf<String?>(null) }
    LaunchedEffect(session) {
        while (true) {
            val now = session.status()
            now.notice?.let { notice = it }
            status = now.copy(notice = notice)
            if (!now.running) {
                if (now.stopped != "stopped") state.message = "El juego se detuvo: ${now.stopped}"
                state.stop(saveAutomatic = false)
                break
            }
            delay(500)
            if (now.notice == null) notice = null
        }
    }
    return status
}

/**
 * The cheats of a game: those written are turned on and off, and the list is written or pasted
 * as text (a name between square brackets, then its lines of two words of eight digits).
 */
@Composable
fun CheatsMenu(session: GameSession, onBack: () -> Unit) {
    val port = session.port
    var text by remember(port.dir) { mutableStateOf(port.cheatsText()) }
    var on by remember(port.dir) { mutableStateOf(port.cheatsOn()) }
    var editing by remember(port.dir) { mutableStateOf(text.isBlank()) }
    val cheats = remember(text) { port.cheatsOf(text) }
    fun keep() {
        port.saveCheats(text, on.intersect(cheats.map { it.first }.toSet()))
        session.applyCheats()
    }
    Label("Trucos", size = 16.sp, weight = FontWeight.SemiBold)
    if (editing) {
        val field = RoundedCornerShape(10.dp)
        Label("Escribe o pega los códigos: el nombre entre corchetes y debajo sus líneas.", size = 12.sp, color = Ink.Soft)
        Box(Modifier.fillMaxWidth().height(180.dp).background(Color.White, field).border(1.dp, Ink.Line, field).padding(10.dp)) {
            if (text.isEmpty()) Label("[Vidas infinitas]\n0XXXXXXX YYYYYYYY", color = Ink.Soft)
            BasicTextField(
                value = text,
                onValueChange = { text = it },
                textStyle = TextStyle(color = Ink.Text, fontSize = 13.sp, fontFamily = FontFamily.Monospace),
                modifier = Modifier.fillMaxSize(),
            )
        }
        PrimaryButton("Guardar la lista", Modifier.fillMaxWidth()) {
            keep()
            editing = false
        }
    } else {
        if (cheats.isEmpty()) Label("No hay trucos escritos para este juego.", color = Ink.Soft)
        for ((name, _) in cheats) {
            OutlineButton((if (name in on) "Activado · " else "Apagado · ") + name, Modifier.fillMaxWidth(), selected = name in on) {
                on = if (name in on) on - name else on + name
                keep()
            }
        }
        OutlineButton("Editar la lista", Modifier.fillMaxWidth()) { editing = true }
        Label("Los códigos escriben en la memoria del juego en cada cuadro; uno equivocado puede colgarlo. Un truco apagado deja de escribir, pero lo que ya cambió se queda.", size = 12.sp, color = Ink.Soft)
    }
    OutlineButton("Volver", Modifier.fillMaxWidth(), onClick = onBack)
}

/**
 * The system's keyboard: the game waits for a text (a name, a message) and the device's own
 * keyboard writes it. The game goes on running behind, as on the console.
 */
@Composable
fun KeyboardDialog(session: GameSession, request: KeyboardRequest) {
    var text by remember(request) { mutableStateOf(request.initial.take(request.most)) }
    // Answered once: the request stays on screen until the next status read takes it away.
    var answered by remember(request) { mutableStateOf(false) }
    val enough = request.empty || text.isNotBlank()
    val field = RoundedCornerShape(10.dp)
    Box(Modifier.fillMaxSize().background(Color(0x99000000)).pressable(RoundedCornerShape(0.dp)) { }, contentAlignment = Alignment.Center) {
        Card(Modifier.padding(24.dp).widthIn(max = 420.dp), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Label("El juego pide un texto", size = 16.sp, weight = FontWeight.SemiBold)
                Box(Modifier.fillMaxWidth().background(Color.White, field).border(1.dp, Ink.Line, field).padding(horizontal = 12.dp, vertical = 12.dp)) {
                    if (text.isEmpty()) Label(request.hint.ifEmpty { "Escribe aquí" }, color = Ink.Soft, maxLines = 1)
                    BasicTextField(
                        value = text,
                        onValueChange = { typed ->
                            val kept = if (request.digits) typed.filter { it.isDigit() } else typed
                            text = (if (request.lines) kept else kept.replace("\n", "")).take(request.most)
                        },
                        singleLine = !request.lines,
                        textStyle = TextStyle(color = Ink.Text, fontSize = 16.sp, fontFamily = KitsuFont),
                        keyboardOptions = KeyboardOptions(keyboardType = if (request.digits) KeyboardType.Number else KeyboardType.Text),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Label("${text.length} de ${request.most}", size = 12.sp, color = Ink.Soft)
                PrimaryButton("Aceptar", Modifier.fillMaxWidth(), enabled = enough && !answered) {
                    answered = true
                    session.answerKeyboard(text)
                }
                if (request.cancel) OutlineButton("Cancelar", Modifier.fillMaxWidth()) {
                    if (!answered) {
                        answered = true
                        session.answerKeyboard(null)
                    }
                }
            }
        }
    }
}

/** The line under the toolbar: speed when it is not the console's (the device cannot keep up, or fast forward is on), and save/load results. */
fun statusLine(status: SessionStatus): String? = when {
    status.reading != null -> "Leyendo los sombreadores del juego: ${status.reading.first} de ${status.reading.second}…"
    status.preparing != null -> "Compilando sombreadores: ${status.preparing.first} de ${status.preparing.second}…"
    status.notice == "saved" -> "Estado guardado"
    status.notice == "loaded" -> "Estado cargado"
    status.notice?.startsWith("error") == true -> "No se pudo: ${status.notice.removePrefix("error: ")}"
    status.speed in 0.01f..0.97f || status.speed > 1.03f -> "Velocidad ${(status.speed * 100).toInt()} %"
    else -> null
}

/** The toolbar of a running game. `wide` adds the buttons the two-screen design has room for. */
@Composable
fun GameToolbar(state: AppState, session: GameSession, wide: Boolean, onMenu: () -> Unit, onSwap: () -> Unit) {
    var fast by remember(session) { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth().height(52.dp).padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        IconButton(Icons.Menu, "Menú de pausa", onClick = onMenu)
        Label(session.port.title, Modifier.weight(1f), weight = FontWeight.SemiBold, maxLines = 1)
        IconButton(Icons.Save, "Guardar estado") { session.saveState(1) }
        if (wide) {
            IconButton(Icons.Load, "Cargar estado") { session.loadState(1) }
            IconButton(Icons.Fast, "Avance rápido 2x", tint = if (fast) Ink.AccentInk else Ink.Text) {
                fast = !fast
                session.setSpeed(if (fast) 2 else 1)
            }
        }
        IconButton(Icons.Swap, "Intercambiar pantallas", onClick = onSwap)
    }
}

/** The game in one window: the phone's design upright, and the screens with controls over them sideways. */
@Composable
fun PlayScreen(state: AppState, session: GameSession) {
    val status = rememberStatus(state, session)
    var menu by remember(session) { mutableStateOf(false) }
    val port = state.port(session.port.dir) ?: session.port
    val layout = state.layout(port)
    val controls = state.showTouchControls(port)
    val order = if (state.swapScreens) listOf(1, 0) else listOf(0, 1)
    DisposableEffect(session, menu) {
        session.setPaused(menu)
        onDispose { }
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val upright = maxHeight > maxWidth
        Column(Modifier.fillMaxSize()) {
            GameToolbar(state, session, wide = !upright, onMenu = { menu = true }) { state.swapScreens = !state.swapScreens }
            statusLine(status)?.let { Label(it, Modifier.padding(horizontal = 16.dp), size = 12.sp, color = Ink.Soft) }
            if (upright) {
                Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    when (layout) {
                        ScreenLayout.TopOnly -> ScreenBox(session, order[0], Modifier.fillMaxWidth())
                        ScreenLayout.SideBySide -> Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            ScreenBox(session, order[0], Modifier.weight(400f))
                            ScreenBox(session, order[1], Modifier.weight(320f))
                        }
                        else -> {
                            // Both screens at the same scale, as on the console.
                            ScreenBox(session, order[0], Modifier.fillMaxWidth(if (order[0] == 0) 1f else 0.8f))
                            ScreenBox(session, order[1], Modifier.fillMaxWidth(if (order[1] == 0) 1f else 0.8f))
                        }
                    }
                }
                if (controls) UprightControls(session, Modifier.weight(1f)) else Spacer(Modifier.weight(1f))
            } else {
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    Row(Modifier.fillMaxSize().padding(horizontal = if (controls) 150.dp else 8.dp, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally), verticalAlignment = Alignment.CenterVertically) {
                        when (layout) {
                            ScreenLayout.TopOnly -> ScreenBox(session, order[0], Modifier.fillMaxHeight(), byHeight = true)
                            ScreenLayout.Stacked -> Column(Modifier.fillMaxHeight(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                ScreenBox(session, order[0], Modifier.weight(1f), byHeight = true)
                                ScreenBox(session, order[1], Modifier.weight(1f), byHeight = true)
                            }
                            else -> {
                                ScreenBox(session, order[0], Modifier.weight(if (order[0] == 0) 400f else 320f))
                                ScreenBox(session, order[1], Modifier.weight(if (order[1] == 0) 400f else 320f))
                            }
                        }
                    }
                    if (controls) SidewaysControls(session)
                }
            }
        }
        if (menu) PauseMenu(state, session) { menu = false }
        status.keyboard?.let { KeyboardDialog(session, it) }
    }
}

/** A screen with the design's rounded corners, sized by the width or the height it is given. */
@Composable
private fun ScreenBox(session: GameSession, screen: Int, modifier: Modifier, byHeight: Boolean = false) {
    val ratio = if (screen == 0) 400f / 240f else 320f / 240f
    Box(modifier.aspectRatio(ratio, matchHeightConstraintsFirst = byHeight).clip(RoundedCornerShape(14.dp)).background(Ink.Screen)) {
        GameScreen(session, screen, Modifier.fillMaxSize())
    }
}

/** Buttons held on the touch controls, by the control that holds them. */
private class Held(private val session: GameSession) {
    private val bits = HashMap<String, Int>()

    @Synchronized
    fun set(control: String, value: Int) {
        bits[control] = value
        session.setTouchPad(bits.values.fold(0) { all, b -> all or b })
    }

    /** The stick on the screen: each axis from -1 to 1, right and down positive. */
    fun stick(x: Float, y: Float) = session.setTouchStick(x, y)
}

/** A button that holds its pad bit while a finger is on it (several can be held at once). */
@Composable
private fun PadButton(held: Held, name: String, bit: Int, modifier: Modifier, shape: androidx.compose.ui.graphics.Shape, primary: Boolean = false, content: @Composable () -> Unit) {
    var down by remember { mutableStateOf(false) }
    Box(
        modifier
            .background(if (primary) Ink.Accent else if (down) Ink.Track else Color.White, shape)
            .border(1.dp, if (primary) Ink.Ring else Ink.Line, shape)
            .semantics { contentDescription = name }
            .pointerInput(bit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    down = true
                    held.set(name, bit)
                    do {
                        val event = awaitPointerEvent(PointerEventPass.Main)
                    } while (event.changes.any { it.pressed })
                    down = false
                    held.set(name, 0)
                }
            },
        contentAlignment = Alignment.Center,
    ) { content() }
}

/**
 * A round pad that reports where a finger pushes: as the console's circle pad, by how far, with
 * `stick` (which also draws the knob), and otherwise as the directions of the D-pad.
 */
@Composable
private fun DirectionPad(held: Held, name: String, size: Dp, stick: Boolean) {
    var push by remember { mutableStateOf(Offset.Zero) }
    Box(
        Modifier.size(size)
            .then(if (stick) Modifier.background(Ink.Track, CircleShape).border(1.dp, Ink.Line, CircleShape) else Modifier)
            .semantics { contentDescription = name }
            .pointerInput(Unit) {
                awaitEachGesture {
                    val first = awaitFirstDown(requireUnconsumed = false)
                    val centre = Offset(this.size.width / 2f, this.size.height / 2f)
                    var position = first.position
                    while (true) {
                        val offset = (position - centre) / (this.size.width / 2f)
                        push = if (hypot(offset.x, offset.y) > 1f) offset / hypot(offset.x, offset.y) else offset
                        var bits = 0
                        if (stick) {
                            held.stick(push.x, push.y)
                        } else if (hypot(offset.x, offset.y) > 0.3f) {
                            // Eight directions: an axis counts when it is at least 40 % of the other.
                            if (offset.x < 0 && abs(offset.x) > abs(offset.y) * 0.4f) bits = bits or Pad.LEFT
                            if (offset.x > 0 && abs(offset.x) > abs(offset.y) * 0.4f) bits = bits or Pad.RIGHT
                            if (offset.y < 0 && abs(offset.y) > abs(offset.x) * 0.4f) bits = bits or Pad.UP
                            if (offset.y > 0 && abs(offset.y) > abs(offset.x) * 0.4f) bits = bits or Pad.DOWN
                        }
                        if (!stick) held.set(name, bits)
                        val event = awaitPointerEvent(PointerEventPass.Main)
                        val change = event.changes.firstOrNull { it.id == first.id } ?: break
                        if (!change.pressed) break
                        position = change.position
                    }
                    push = Offset.Zero
                    if (stick) held.stick(0f, 0f) else held.set(name, 0)
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        if (stick) {
            Box(Modifier.padding(start = (size / 4) * (1 + push.x).coerceIn(0f, 2f), top = (size / 4) * (1 + push.y).coerceIn(0f, 2f)).align(Alignment.TopStart).size(size / 2).background(Color.White, CircleShape).border(1.dp, Ink.Line, CircleShape))
        } else {
            Cross(push, size)
        }
    }
}

/** The D-pad's cross, drawn as in the design; the arm being pushed is tinted. */
@Composable
private fun Cross(push: Offset, size: Dp) {
    val arm = size / 3
    @Composable
    fun Arm(icon: ImageVector, alignment: Alignment, lit: Boolean, shape: RoundedCornerShape) {
        Box(Modifier.fillMaxSize(), contentAlignment = alignment) {
            Box(Modifier.size(arm).background(if (lit) Ink.Track else Color.White, shape).border(1.dp, Ink.Line, shape), contentAlignment = Alignment.Center) {
                Icon(icon, Ink.Text, 18.dp)
            }
        }
    }
    Arm(Icons.Up, Alignment.TopCenter, push.y < -0.3f, RoundedCornerShape(14.dp, 14.dp, 0.dp, 0.dp))
    Arm(Icons.Left, Alignment.CenterStart, push.x < -0.3f, RoundedCornerShape(14.dp, 0.dp, 0.dp, 14.dp))
    Arm(Icons.Right, Alignment.CenterEnd, push.x > 0.3f, RoundedCornerShape(0.dp, 14.dp, 14.dp, 0.dp))
    Arm(Icons.Down, Alignment.BottomCenter, push.y > 0.3f, RoundedCornerShape(0.dp, 0.dp, 14.dp, 14.dp))
    Box(Modifier.size(arm).background(Ink.Track))
}

@Composable
private fun FaceButtons(held: Held, cell: Dp) {
    Column {
        Row { Spacer(Modifier.size(cell)); Face(held, "X", Pad.X, cell); Spacer(Modifier.size(cell)) }
        Row { Face(held, "Y", Pad.Y, cell); Spacer(Modifier.size(cell)); Face(held, "A", Pad.A, cell, primary = true) }
        Row { Spacer(Modifier.size(cell)); Face(held, "B", Pad.B, cell); Spacer(Modifier.size(cell)) }
    }
}

@Composable
private fun Face(held: Held, name: String, bit: Int, cell: Dp, primary: Boolean = false) {
    PadButton(held, name, bit, Modifier.size(cell), CircleShape, primary) {
        Label(name, weight = FontWeight.ExtraBold, color = if (primary) Color.White else Ink.Text)
    }
}

@Composable
private fun Shoulder(held: Held, name: String, bit: Int, width: Dp) {
    PadButton(held, name, bit, Modifier.width(width).height(44.dp), RoundedCornerShape(22.dp)) {
        Label(name, size = if (name.length > 1) 12.sp else 14.sp, weight = FontWeight.SemiBold)
    }
}

/** The controls under the screens of an upright phone, as the design lays them out. */
@Composable
private fun UprightControls(session: GameSession, modifier: Modifier) {
    val held = remember(session) { Held(session) }
    Column(modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Shoulder(held, "L", Pad.L, 96.dp)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Shoulder(held, "Select", Pad.SELECT, 68.dp)
                Shoulder(held, "Start", Pad.START, 68.dp)
            }
            Shoulder(held, "R", Pad.R, 96.dp)
        }
        Row(Modifier.fillMaxWidth().weight(1f), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.Bottom) {
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                DirectionPad(held, "Palanca analógica", 88.dp, stick = true)
                DirectionPad(held, "Cruceta", 132.dp, stick = false)
            }
            Box(Modifier.padding(bottom = 8.dp)) { FaceButtons(held, 48.dp) }
        }
    }
}

/** The controls over the sides of a phone held sideways, see-through so the game shows. */
@Composable
fun SidewaysControls(session: GameSession) {
    val held = remember(session) { Held(session) }
    Box(Modifier.fillMaxSize().alpha(0.8f).padding(8.dp)) {
        Column(Modifier.align(Alignment.CenterStart), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Shoulder(held, "L", Pad.L, 96.dp)
            DirectionPad(held, "Cruceta", 132.dp, stick = false)
            Shoulder(held, "Select", Pad.SELECT, 68.dp)
        }
        Column(Modifier.align(Alignment.CenterEnd), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Shoulder(held, "R", Pad.R, 96.dp)
            FaceButtons(held, 44.dp)
            Shoulder(held, "Start", Pad.START, 68.dp)
        }
    }
}

/** The pause menu: the game is paused while it is open. */
@Composable
fun PauseMenu(state: AppState, session: GameSession, onClose: () -> Unit) {
    var picking by remember { mutableIntStateOf(0) } // 0 menu, 1 save to a slot, 2 load a slot, 3 cheats
    val slots = remember(picking) { session.port.slots() }
    Box(Modifier.fillMaxSize().background(Color(0x99000000)).pressable(RoundedCornerShape(0.dp), onClick = onClose), contentAlignment = Alignment.Center) {
        Card(Modifier.padding(24.dp).widthIn(max = 420.dp), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                when (picking) {
                    0 -> {
                        Label("Pausa · ${session.port.title}", size = 16.sp, weight = FontWeight.SemiBold)
                        PrimaryButton("Seguir jugando", Modifier.fillMaxWidth(), icon = Icons.Play, onClick = onClose)
                        OutlineButton("Guardar estado en una ranura", Modifier.fillMaxWidth()) { picking = 1 }
                        OutlineButton("Cargar un estado", Modifier.fillMaxWidth()) { picking = 2 }
                        OutlineButton("Trucos", Modifier.fillMaxWidth()) { picking = 3 }
                        OutlineButton("Salir a la biblioteca", Modifier.fillMaxWidth()) {
                            onClose()
                            state.stop()
                        }
                        Label("Al salir se guarda un estado automático para reanudar. La partida guardada dentro del juego se conserva aparte.", size = 12.sp, color = Ink.Soft)
                        state.library.modsDir(session.port)?.let {
                            Label("Mods: los archivos puestos en ${it.path}/romfs, con la misma ruta que los del juego, se leen en su lugar al iniciarlo.", size = 12.sp, color = Ink.Soft)
                        }
                    }
                    3 -> CheatsMenu(session) { picking = 0 }
                    else -> {
                        Label(if (picking == 1) "Guardar en…" else "Cargar…", size = 16.sp, weight = FontWeight.SemiBold)
                        for (slot in 1..Port.SLOTS) {
                            val existing = slots.firstOrNull { it.slot == slot }
                            if (picking == 2 && existing == null) continue
                            OutlineButton("Ranura $slot" + (existing?.let { " · ${ago(it.savedAt)}" } ?: " · vacía"), Modifier.fillMaxWidth()) {
                                if (picking == 1) session.saveState(slot) else session.loadState(slot)
                                onClose()
                            }
                        }
                        if (picking == 2 && slots.none { it.slot > 0 }) Label("No hay ranuras guardadas.", color = Ink.Soft)
                        OutlineButton("Volver", Modifier.fillMaxWidth()) { picking = 0 }
                    }
                }
            }
        }
    }
}
