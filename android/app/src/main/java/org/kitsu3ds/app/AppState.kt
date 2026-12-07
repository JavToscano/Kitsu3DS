package org.kitsu3ds.app

import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import kotlin.concurrent.thread

enum class Tab(val label: String) { Library("Biblioteca"), Ports("Ports"), Settings("Ajustes") }

/** The stages of generating a port, as the core numbers them. */
val GENERATION_STAGES = listOf(
    "Comprobar la copia del juego",
    "Preparar el ejecutable",
    "Copiar los datos del juego",
    "Leer los sombreadores del juego",
    "Escribir el icono y el manifiesto",
    "Compilar los sombreadores",
)

/** A port being generated, or how the last one ended. */
data class Generation(
    val stage: Int = 0,
    val fraction: Float = 0f,
    val error: String? = null,
    val finished: Boolean = false,
    /** The port's directory, once it is in the library (its programs may still be being linked). */
    val dir: File? = null,
    /** The game's box art, fetched as soon as the file picked says which game it is. */
    val cover: android.graphics.Bitmap? = null,
) {
    /** Whether it is still going on. */
    val running: Boolean get() = !finished && error == null
}

/** A question the user has to answer before something is deleted. */
data class Question(val title: String, val text: String, val confirm: String, val action: () -> Unit)

/**
 * Everything the screens show, in one place, so that the activity's window and the second
 * display's window draw the same state.
 */
class AppState(private val context: Context) {
    val library = Library(context)
    private val main = Handler(Looper.getMainLooper())
    private val prefs = context.getSharedPreferences("kitsu", Context.MODE_PRIVATE)

    var ports by mutableStateOf(library.ports())

    /** Counts refreshes: what is read from files (saved states) is recomputed when it changes. */
    var revision by mutableStateOf(0)
        private set
    var tab by mutableStateOf(Tab.Library)
    /** The port whose detail screen is open. */
    var detail by mutableStateOf<File?>(null)
    /** The port highlighted in the library of a two-screen device. */
    var selected by mutableStateOf<File?>(null)
    var session by mutableStateOf<GameSession?>(null)
        private set
    var starting by mutableStateOf(false)
        private set
    /** The port being opened, while its cartridge goes in ([Inserting]). */
    var inserting by mutableStateOf<Port?>(null)
        private set
    var generation by mutableStateOf<Generation?>(null)
    var message by mutableStateOf<String?>(null)
    var question by mutableStateOf<Question?>(null)
    var fontPresent by mutableStateOf(library.sharedFont.exists())
        private set
    /** Whether a second display is showing the other half of the interface. */
    var secondDisplay by mutableStateOf(false)
    /** Whether box art is fetched from the internet for ports that have none. */
    var fetchCovers by mutableStateOf(prefs.getBoolean("covers", true))
        private set

    /** Ports whose box art was asked for since the app started, found or not. */
    private val coversAsked = HashSet<File>()

    var swapDisplays by mutableStateOf(prefs.getBoolean("swap", false))
        private set
    /** In one window, whether the game's bottom screen is shown above the top one. */
    var swapScreens by mutableStateOf(false)
    var controllerConnected by mutableStateOf(hasController())
        private set

    fun port(dir: File?): Port? = ports.firstOrNull { it.dir == dir }

    fun refresh() {
        ports = library.ports()
        revision++
        fontPresent = library.sharedFont.exists()
        controllerConnected = hasController()
        fetchMissingCovers()
    }

    fun update(port: Port, settings: PortSettings) {
        library.save(port, settings)
        refresh()
    }

    fun toggleSwapDisplays() {
        swapDisplays = !swapDisplays
        prefs.edit().putBoolean("swap", swapDisplays).apply()
    }

    /** Asks before deleting a port with everything saved in it. */
    fun askDelete(port: Port) {
        question = Question(
            "Borrar ${port.title}",
            "Se borran el port, la partida guardada del juego y sus estados guardados. No se puede deshacer.",
            "Borrar",
        ) {
            library.delete(port)
            if (detail == port.dir) detail = null
            if (selected == port.dir) selected = null
            refresh()
        }
    }

    fun toggleFetchCovers() {
        fetchCovers = !fetchCovers
        prefs.edit().putBoolean("covers", fetchCovers).apply()
        if (fetchCovers) fetchMissingCovers()
    }

    /**
     * Fetches the box art of the ports that have none, once each per run of the app. Only the
     * game's product code leaves the device.
     */
    fun fetchMissingCovers() {
        if (!fetchCovers) return
        val missing = ports.filter { !it.hasCover && coversAsked.add(it.dir) }
        if (missing.isEmpty()) return
        thread(name = "kitsu-covers") {
            var found = false
            for (port in missing) {
                val bytes = fetchCover(port.coverAddresses()) ?: continue
                if (keepCover(port.dir, bytes)) found = true
            }
            if (found) main.post { refresh() }
        }
    }

    /** The first picture of a sensible size that one of [addresses] gives. Not for the main thread. */
    private fun fetchCover(addresses: List<String>): ByteArray? {
        for (address in addresses) {
            val bytes = runCatching {
                val connection = URL(address).openConnection() as HttpURLConnection
                connection.connectTimeout = 8000
                connection.readTimeout = 8000
                connection.setRequestProperty("User-Agent", "Kitsu3DS")
                try {
                    if (connection.responseCode == 200) connection.inputStream.use { it.readBytes() } else null
                } finally {
                    connection.disconnect()
                }
            }.getOrNull() ?: continue
            // Only what decodes as a picture of a sensible size is kept.
            if (bytes.size > 4 shl 20 || BitmapFactory.decodeByteArray(bytes, 0, bytes.size) == null) continue
            return bytes
        }
        return null
    }

    /** Writes [bytes] as the cover of the port in [dir], whole or not at all. */
    private fun keepCover(dir: File, bytes: ByteArray): Boolean {
        val partial = File(dir, "cover.part")
        return runCatching { partial.writeBytes(bytes) }.isSuccess && partial.renameTo(File(dir, "cover.jpg"))
    }

    /** The cover fetched for the port being generated, until the port is there to keep it. */
    private var generatingCover: ByteArray? = null

    /** Gives the port in [dir] the cover fetched while it was generated, if it has none. */
    private fun keepGeneratedCover(dir: File?) {
        val bytes = generatingCover ?: return
        if (dir == null || !dir.isDirectory) return
        if (!File(dir, "cover.jpg").exists()) keepCover(dir, bytes)
        generatingCover = null
    }

    /** Generates a port from the file the user picked. */
    fun generate(uri: Uri) {
        if (generation?.let { !it.finished && it.error == null } == true) return
        generation = Generation()
        val before = ports.map { it.dir }.toSet()
        generatingCover = null
        // Which game it is is in the first bytes of the file: its cover is on the cartridge
        // from the start. Only the game's product code leaves the device.
        if (fetchCovers) thread(name = "kitsu-cover") {
            val code = runCatching { context.contentResolver.openInputStream(uri)?.use { productCodeOf(it) } }.getOrNull()
            val bytes = code?.let { fetchCover(coverAddressesOf(it)) } ?: return@thread
            val picture = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: return@thread
            main.post {
                val now = generation ?: return@post
                if (now.error != null) return@post
                generatingCover = bytes
                generation = now.copy(cover = picture)
                if (now.dir != null) {
                    keepGeneratedCover(now.dir)
                    refresh()
                }
            }
        }
        thread(name = "kitsu-port") {
            val result = runCatching {
                val descriptor = context.contentResolver.openFileDescriptor(uri, "r")
                    ?: error("no se pudo abrir el archivo")
                // The core takes the descriptor over and closes it.
                val answer = Native.generatePort(descriptor.detachFd(), library.portsDir.path) { stage, fraction ->
                    main.post {
                        val now = generation ?: Generation()
                        // The port is in the library from the last stage on: its cover is asked for then.
                        if (stage == GENERATION_STAGES.lastIndex && now.stage != stage) refresh()
                        val dir = now.dir ?: ports.firstOrNull { it.dir !in before }?.dir
                        if (dir != null && generatingCover != null) {
                            keepGeneratedCover(dir)
                            refresh()
                        }
                        generation = now.copy(stage = stage, fraction = fraction, dir = dir)
                    }
                }
                JSONObject(answer)
            }
            main.post {
                val answer = result.getOrNull()
                generation = when {
                    answer?.optBoolean("ok") == true -> {
                        val dir = File(answer.optString("dir"))
                        keepGeneratedCover(dir)
                        Generation(stage = GENERATION_STAGES.size, fraction = 1f, finished = true, dir = dir, cover = generation?.cover)
                    }
                    else -> Generation(
                        stage = generation?.stage ?: 0,
                        error = explain(answer?.optString("error") ?: result.exceptionOrNull()?.message ?: "error desconocido"),
                    )
                }
                refresh()
                if (answer?.optBoolean("ok") == true) selected = File(answer.optString("dir"))
            }
        }
    }

    /** The core's reasons, said for the person holding the device. */
    private fun explain(error: String): String = when {
        error.contains("encrypt", ignoreCase = true) ->
            "La copia está cifrada. Kitsu3DS necesita una copia descifrada de tu propio cartucho. ($error)"
        error.contains("unrecognised", ignoreCase = true) || error.contains("cartridge images", ignoreCase = true) ->
            "El archivo no es una imagen de cartucho (.3ds/.cci). ($error)"
        else -> error
    }

    /** Copies the console's shared font the user picked into the app's storage. */
    fun importFont(uri: Uri) {
        thread(name = "kitsu-font") {
            val result = runCatching {
                val bytes = context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                    ?: error("no se pudo abrir el archivo")
                if (bytes.size < 0x100000 || bytes.size > 0x800000) {
                    error("el archivo no tiene el tamaño de una fuente compartida (${megabytes(bytes.size.toLong())})")
                }
                library.sharedFont.writeBytes(bytes)
            }
            main.post {
                result.exceptionOrNull()?.let { message = "No se importó la fuente: ${it.message}" }
                refresh()
            }
        }
    }

    /** Starts a port, from a saved state if one is given. */
    fun play(port: Port, resume: SaveSlot?) {
        if (starting || session != null) return
        if (port.needsRegeneration) {
            message = "Este port se generó con otra versión de Kitsu3DS. Genéralo de nuevo desde Ports."
            return
        }
        starting = true
        inserting = port
        val began = android.os.SystemClock.uptimeMillis()
        val played = library.save(port, port.settings.copy(lastPlayed = System.currentTimeMillis()))
        thread(name = "kitsu-start") {
            val result = GameSession.start(played, library.sharedFont, resume, library.modsDir(played))
            // The game is shown once the cartridge is in, however soon it was ready.
            val left = (INSERT_MILLIS - (android.os.SystemClock.uptimeMillis() - began)).coerceAtLeast(0)
            main.postDelayed({
                starting = false
                inserting = null
                result.onSuccess { session = it; it.hintLoad(context); it.followMotion(context); it.applyCheats() }
                result.onFailure { message = "No se pudo iniciar ${port.title}: ${it.message}" }
                refresh()
            }, left)
        }
    }

    /** Leaves the game, saving the automatic state to resume from. */
    fun stop(saveAutomatic: Boolean = true) {
        val running = session ?: return
        session = null
        thread(name = "kitsu-stop") {
            running.close(saveAutomatic)
            main.post { refresh() }
        }
    }

    /**
     * How this port's screens are laid out now: what the user chose, or by itself one screen on
     * each display where there are two and stacked otherwise. Never [ScreenLayout.Auto].
     */
    fun layout(port: Port): ScreenLayout = when (port.settings.layout) {
        ScreenLayout.Auto, ScreenLayout.TwoDisplays -> if (secondDisplay) ScreenLayout.TwoDisplays else ScreenLayout.Stacked
        else -> port.settings.layout
    }

    /** Whether the on-screen controls should show for this port now. */
    fun showTouchControls(port: Port): Boolean = when (port.settings.touchControls) {
        TouchControls.Always -> true
        TouchControls.Never -> false
        TouchControls.Auto -> !controllerConnected
    }

    private fun hasController(): Boolean = InputDevice.getDeviceIds().any { id ->
        val device = InputDevice.getDevice(id) ?: return@any false
        !device.isVirtual && device.sources and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD
    }

    /** A key of a controller while a game runs. Returns whether it was the game's. */
    fun onKey(event: KeyEvent): Boolean {
        val running = session ?: return false
        val bit = Pad.ofKey(event.keyCode)
        if (bit == 0) return false
        when (event.action) {
            KeyEvent.ACTION_DOWN -> running.key(bit, true)
            KeyEvent.ACTION_UP -> running.key(bit, false)
        }
        return true
    }

    /**
     * A stick or a hat of a controller while a game runs: the stick moves the console's circle
     * pad, as far as it is pushed, and the hat is the D-pad.
     */
    fun onMotion(event: MotionEvent): Boolean {
        val running = session ?: return false
        if (event.source and InputDevice.SOURCE_JOYSTICK != InputDevice.SOURCE_JOYSTICK) return false
        // A stick at rest rarely reads exactly zero.
        val rest = { v: Float -> if (kotlin.math.abs(v) < 0.12f) 0f else v }
        running.setStick(rest(event.getAxisValue(MotionEvent.AXIS_X)), rest(event.getAxisValue(MotionEvent.AXIS_Y)))
        val (x, y) = event.getAxisValue(MotionEvent.AXIS_HAT_X) to event.getAxisValue(MotionEvent.AXIS_HAT_Y)
        var bits = 0
        if (x < -0.5f) bits = bits or Pad.LEFT
        if (x > 0.5f) bits = bits or Pad.RIGHT
        if (y < -0.5f) bits = bits or Pad.UP
        if (y > 0.5f) bits = bits or Pad.DOWN
        running.setHat(bits)
        return true
    }
}
