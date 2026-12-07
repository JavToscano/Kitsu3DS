package org.kitsu3ds.app

import android.content.Context
import android.graphics.Bitmap
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.os.Build
import android.os.PerformanceHintManager
import android.view.KeyEvent
import android.view.Surface
import android.view.WindowManager
import org.json.JSONObject
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread
import kotlin.math.hypot
import kotlin.math.roundToInt

/** The console's buttons, as the core's pad bits. */
object Pad {
    const val A = 1 shl 0
    const val B = 1 shl 1
    const val SELECT = 1 shl 2
    const val START = 1 shl 3
    const val RIGHT = 1 shl 4
    const val LEFT = 1 shl 5
    const val UP = 1 shl 6
    const val DOWN = 1 shl 7
    const val R = 1 shl 8
    const val L = 1 shl 9
    const val X = 1 shl 10
    const val Y = 1 shl 11

    /**
     * The pad bit of a key of a game controller or keyboard, or 0. The face buttons follow the
     * position Nintendo prints them at: Android's "A" is the bottom button, the console's B.
     */
    fun ofKey(keyCode: Int): Int = when (keyCode) {
        KeyEvent.KEYCODE_BUTTON_A -> B
        KeyEvent.KEYCODE_BUTTON_B -> A
        KeyEvent.KEYCODE_BUTTON_X -> Y
        KeyEvent.KEYCODE_BUTTON_Y -> X
        KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_BUTTON_L2 -> L
        KeyEvent.KEYCODE_BUTTON_R1, KeyEvent.KEYCODE_BUTTON_R2 -> R
        KeyEvent.KEYCODE_BUTTON_START -> START
        KeyEvent.KEYCODE_BUTTON_SELECT -> SELECT
        KeyEvent.KEYCODE_DPAD_UP -> UP
        KeyEvent.KEYCODE_DPAD_DOWN -> DOWN
        KeyEvent.KEYCODE_DPAD_LEFT -> LEFT
        KeyEvent.KEYCODE_DPAD_RIGHT -> RIGHT
        else -> 0
    }
}

/** How a session is doing, as the core reports it. */
data class SessionStatus(
    val running: Boolean = true,
    val stopped: String? = null,
    val speed: Float = 0f,
    val renderer: String = "",
    val notice: String? = null,
    /** While kept graphics programs are linked again before the game starts: done and total. */
    val preparing: Pair<Int, Int>? = null,
    /** Files of the game read for the programs they foretell, and of how many: once, for a port made before ports kept them. */
    val reading: Pair<Int, Int>? = null,
    /** While the game waits for a text from the system's keyboard: what it asks for. */
    val keyboard: KeyboardRequest? = null,
)

/** What a game asks of the system's keyboard. */
data class KeyboardRequest(
    val hint: String,
    val initial: String,
    /** The most characters the text may have. */
    val most: Int,
    val digits: Boolean,
    val lines: Boolean,
    /** Whether the game takes giving up for an answer. */
    val cancel: Boolean,
    /** Whether the game takes an empty text. */
    val empty: Boolean,
)

/**
 * A running port: owns the core's session, the bitmaps its screens are copied into and the
 * thread that plays its sound. With [direct] the graphics card draws the screens straight on
 * the surfaces given with [attach]; the bitmaps then only get a picture now and then.
 */
class GameSession private constructor(val port: Port, private val id: Long, scale: Int, val direct: Boolean) {
    private val factor = scale.coerceAtLeast(1)
    private val buffers = arrayOf(direct(400 * 240 * 4 * factor * factor), direct(320 * 240 * 4 * factor * factor))
    private val bitmaps = arrayOfNulls<Bitmap>(2)
    private val owners = arrayOfNulls<Any>(2)

    // Buttons held on the touch controls and on a controller, kept apart so that releasing one
    // does not release the other.
    @Volatile private var touchPad = 0
    @Volatile private var keyPad = 0
    @Volatile private var stickPad = 0

    // Where the circle pad is pushed, by a controller's stick and by the one on the screen:
    // each axis from -1 to 1, right and down positive as Android gives them.
    @Volatile private var keyStick = 0f to 0f
    @Volatile private var touchStick = 0f to 0f
    @Volatile private var touch: Pair<Int, Int>? = null
    @Volatile private var alive = true
    private var hinting = false
    private var sensors: Pair<SensorManager, SensorEventListener>? = null

    private val audio = thread(name = "kitsu-audio") { playSound() }

    /** The latest image of a screen (0 top, 1 bottom); the same bitmap is reused between calls. */
    @Synchronized
    fun frame(screen: Int): Bitmap? {
        if (!alive) return bitmaps[screen]
        val buffer = buffers[screen]
        buffer.rewind()
        val size = Native.sessionFrame(id, screen, buffer)
        if (size == 0) return bitmaps[screen]
        val (width, height) = (size ushr 16) to (size and 0xFFFF)
        var bitmap = bitmaps[screen]
        if (bitmap == null || bitmap.width != width || bitmap.height != height) {
            bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).apply { setHasAlpha(false) }
            bitmaps[screen] = bitmap
        }
        buffer.rewind()
        buffer.limit(width * height * 4)
        bitmap.copyPixelsFromBuffer(buffer)
        buffer.clear()
        return bitmap
    }

    /** Gives the core the surface of `owner` to draw a screen on (0 top, 1 bottom). */
    @Synchronized
    fun attach(screen: Int, owner: Any, surface: Surface) {
        if (!alive || !surface.isValid) return
        owners[screen] = owner
        Native.sessionSurface(id, screen, surface)
    }

    /** Takes a screen's surface away from the core, unless another owner has attached since. */
    @Synchronized
    fun detach(screen: Int, owner: Any) {
        if (owners[screen] !== owner) return
        owners[screen] = null
        if (alive) Native.sessionSurface(id, screen, null)
    }

    fun setTouchPad(bits: Int) { touchPad = bits; push() }
    /** Directions held on a controller's hat, as pad bits. */
    fun setHat(bits: Int) { stickPad = bits; push() }

    /** A controller's stick, each axis from -1 to 1 (right and down positive). */
    fun setStick(x: Float, y: Float) { keyStick = x to y; push() }

    /** The stick on the screen, likewise. */
    fun setTouchStick(x: Float, y: Float) { touchStick = x to y; push() }
    fun key(bit: Int, down: Boolean) {
        keyPad = if (down) keyPad or bit else keyPad and bit.inv()
        push()
    }

    /** A touch on the bottom screen in its 320x240 pixels, or null when lifted. */
    fun setTouch(point: Pair<Int, Int>?) { touch = point; push() }

    private fun push() {
        if (!alive) return
        val point = touch
        // Whichever stick is pushed farther moves the circle pad; the console counts up as
        // positive and reads at most 156 on an axis.
        val (a, b) = keyStick to touchStick
        val (x, y) = if (hypot(a.first, a.second) >= hypot(b.first, b.second)) a else b
        val reach = hypot(x, y).coerceAtLeast(1f)
        Native.sessionInput(
            id, touchPad or keyPad or stickPad, point?.first ?: -1, point?.second ?: -1,
            (x / reach * CIRCLE_MOST).roundToInt(), (-y / reach * CIRCLE_MOST).roundToInt(),
        )
    }

    fun setPaused(paused: Boolean) { if (alive) Native.sessionCommand(id, if (paused) 0 else 1, "") }
    fun setSpeed(speed: Int) { if (alive) Native.sessionCommand(id, 2, speed.toString()) }

    /** Asks for the state to be saved to a slot, with what the top screen shows as its picture. */
    fun saveState(slot: Int) {
        if (!alive) return
        val file = port.slotFile(slot)
        file.parentFile?.mkdirs()
        Native.sessionCommand(id, 3, file.path)
        frame(0)?.let { top ->
            runCatching {
                File(file.parentFile, file.nameWithoutExtension + ".png").outputStream().use {
                    Bitmap.createScaledBitmap(top, 200, 120, true).compress(Bitmap.CompressFormat.PNG, 90, it)
                }
            }
        }
    }

    fun loadState(slot: Int) { if (alive) Native.sessionCommand(id, 4, port.slotFile(slot).path) }

    /** Runs the cheats of the port that are on, from the next frame. */
    fun applyCheats() { if (alive) Native.sessionCommand(id, 7, port.cheatsToRun()) }

    /** Answers the system's keyboard: the text, or null for giving up. */
    fun answerKeyboard(text: String?) { if (alive) Native.sessionCommand(id, if (text != null) 5 else 6, text ?: "") }

    fun status(): SessionStatus {
        if (!alive) return SessionStatus(running = false, stopped = "stopped")
        return runCatching {
            val json = JSONObject(Native.sessionStatus(id))
            SessionStatus(
                running = json.getBoolean("running"),
                stopped = json.optString("stopped").takeIf { !json.isNull("stopped") },
                speed = json.optDouble("speed", 0.0).toFloat(),
                renderer = json.optString("renderer"),
                notice = json.optString("notice").takeIf { !json.isNull("notice") },
                preparing = json.optJSONArray("preparing")?.let { it.optInt(0) to it.optInt(1) },
                reading = json.optJSONArray("reading")?.let { it.optInt(0) to it.optInt(1) },
                keyboard = json.optJSONObject("keyboard")?.let {
                    KeyboardRequest(it.optString("hint"), it.optString("initial"), it.optInt("most", 16), it.optBoolean("digits"), it.optBoolean("lines"), it.optBoolean("cancel"), it.optBoolean("empty"))
                },
            )
        }.getOrDefault(SessionStatus())
    }

    /**
     * Saves the automatic state, waits briefly for it to be written, and ends the session. Call
     * from a background thread.
     */
    fun close(saveAutomatic: Boolean) {
        sensors?.let { (manager, listener) -> manager.unregisterListener(listener) }
        sensors = null
        if (!alive) return
        if (saveAutomatic && status().running) {
            saveState(0)
            // The state is written between two frames; a paused or stuck game answers late.
            var tries = 0
            while (tries++ < 60 && status().notice == null) Thread.sleep(50)
        }
        alive = false
        audio.join(500)
        synchronized(this) { Native.sessionStop(id) }
    }

    /**
     * Tells the system how long each frame's work takes against the time it has (Android's
     * performance hints, from Android 12): the system then picks the cores and the clock speed
     * for the emulation thread from what the game needs, not from how busy the thread looked a
     * moment ago. Without it a frame that suddenly costs more runs late before the processor
     * speeds up. Does nothing where the system has no such hints.
     */
    fun hintLoad(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S || hinting) return
        val manager = context.getSystemService(PerformanceHintManager::class.java) ?: return
        hinting = true
        thread(name = "kitsu-hints") {
            var hints: PerformanceHintManager.Session? = null
            while (alive) {
                Thread.sleep(HINT_MILLIS)
                val work = synchronized(this) { if (alive) Native.sessionWork(id) else 0L }
                val (thread, micros) = (work ushr 32).toInt() to (work and 0xFFFF_FFFFL)
                if (thread == 0 || micros == 0L) continue
                if (hints == null) {
                    hints = runCatching { manager.createHintSession(intArrayOf(thread), FRAME_NANOS) }.getOrNull()
                        ?: return@thread
                }
                runCatching { hints.reportActualWorkDuration(micros * 1000) }
            }
            hints?.close()
        }
    }

    /**
     * Gives the game what the device's accelerometer and gyroscope read, for as long as the
     * session lives: games that are steered or aimed by moving the console read them. Does
     * nothing on a device without them.
     */
    fun followMotion(context: Context) {
        if (sensors != null) return
        val manager = context.getSystemService(SensorManager::class.java) ?: return
        val window = context.getSystemService(WindowManager::class.java)
        val listener = object : SensorEventListener {
            private val acceleration = FloatArray(3)
            private val turning = FloatArray(3)

            override fun onSensorChanged(event: SensorEvent) {
                if (!alive) return
                // Sensors count along the device as it is built; the game is told along the
                // screen as it is shown now.
                @Suppress("DEPRECATION")
                val quarter = window?.defaultDisplay?.rotation ?: Surface.ROTATION_0
                val (x, y) = event.values[0] to event.values[1]
                val (right, top) = when (quarter) {
                    Surface.ROTATION_90 -> -y to x
                    Surface.ROTATION_180 -> -x to -y
                    Surface.ROTATION_270 -> y to -x
                    else -> x to y
                }
                val into = if (event.sensor.type == Sensor.TYPE_GYROSCOPE) turning else acceleration
                into[0] = right; into[1] = top; into[2] = event.values[2]
                Native.sessionMotion(
                    id, acceleration[0], acceleration[1], acceleration[2],
                    turning[0], turning[1], turning[2],
                )
            }

            override fun onAccuracyChanged(sensor: Sensor, accuracy: Int) {}
        }
        for (type in intArrayOf(Sensor.TYPE_ACCELEROMETER, Sensor.TYPE_GYROSCOPE)) {
            manager.getDefaultSensor(type)?.let {
                manager.registerListener(listener, it, SensorManager.SENSOR_DELAY_GAME)
            }
        }
        sensors = manager to listener
    }

    private fun playSound() {
        val frames = 480
        val format = AudioFormat.Builder()
            .setSampleRate(RATE)
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
            .build()
        val minimum = AudioTrack.getMinBufferSize(RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT)
        val track = runCatching {
            AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_GAME)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build()
                )
                .setAudioFormat(format)
                .setBufferSizeInBytes(maxOf(minimum, frames * 4 * 4))
                .setTransferMode(AudioTrack.MODE_STREAM)
                .build()
        }.getOrNull() ?: return
        val samples = ShortArray(frames * 2)
        track.play()
        while (alive) {
            if (!Native.sessionAudio(id, samples, samples.size)) samples.fill(0)
            track.write(samples, 0, samples.size)
        }
        runCatching { track.stop() }
        track.release()
    }

    companion object {
        private const val RATE = 48_000

        /** The farthest the console's circle pad reads on an axis. */
        private const val CIRCLE_MOST = 156

        /** How often the frames' work is reported to the system. */
        private const val HINT_MILLIS = 50L

        /**
         * The time the system is asked to fit a frame's work in: half of the 16.7 ms a frame
         * lasts. Asked for a little under the whole frame (15 ms, as it was at first), the
         * system leaves the processor at a clock where a usual frame just fits, and the frame
         * that costs twice as much (a race's start, many karts in view) comes out late before
         * the clock has gone up.
         */
        private const val FRAME_NANOS = 8_333_333L

        private fun direct(bytes: Int): ByteBuffer =
            ByteBuffer.allocateDirect(bytes).order(ByteOrder.nativeOrder())

        /** Starts a port; call from a background thread (loading takes a moment). */
        fun start(port: Port, sharedFont: File, resume: SaveSlot?, mods: File?): Result<GameSession> = runCatching {
            val scale = port.settings.scale
            val answer = JSONObject(
                Native.sessionStart(
                    port.rom.path,
                    if (sharedFont.exists()) sharedFont.path else "",
                    port.saveFile.path,
                    resume?.file?.path ?: "",
                    mods?.path ?: "",
                    scale,
                    RATE,
                )
            )
            if (!answer.optBoolean("ok")) error(answer.optString("error", "no se pudo iniciar el juego"))
            GameSession(port, answer.getLong("id"), scale, answer.optBoolean("direct"))
        }
    }
}
