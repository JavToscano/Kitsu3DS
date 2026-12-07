package org.kitsu3ds.app

import java.nio.ByteBuffer

/** Progress of a port being generated; called on the thread that called [Native.generatePort]. */
fun interface PortListener {
    fun onProgress(stage: Int, fraction: Float)
}

/**
 * The Rust core (`crates/kitsune-android`). Every function documents itself there, in
 * `src/jni.rs`; results that can fail come back as JSON with an `ok` field.
 */
object Native {
    init {
        System.loadLibrary("kitsune_android")
    }

    external fun generatePort(fd: Int, library: String, listener: PortListener): String

    external fun refreshIcon(port: String): Boolean

    external fun sessionStart(
        rom: String,
        sharedFont: String,
        saveFile: String,
        state: String,
        mods: String,
        scale: Int,
        audioRate: Int,
    ): String

    external fun sessionInput(id: Long, pad: Int, touchX: Int, touchY: Int, stickX: Int, stickY: Int)

    /**
     * What the accelerometer (m/s²) and the gyroscope (radians per second) read, along the
     * screen's right, its top and out of it.
     */
    external fun sessionMotion(id: Long, ax: Float, ay: Float, az: Float, gx: Float, gy: Float, gz: Float)

    external fun sessionSurface(id: Long, screen: Int, surface: android.view.Surface?)

    external fun sessionFrame(id: Long, screen: Int, pixels: ByteBuffer): Int

    external fun sessionAudio(id: Long, samples: ShortArray, count: Int): Boolean

    external fun sessionCommand(id: Long, command: Int, argument: String)

    external fun sessionStatus(id: Long): String

    /** The emulation thread's number (high half) and the longest frame since the last call, in microseconds (low half). */
    external fun sessionWork(id: Long): Long

    external fun sessionStop(id: Long)
}
