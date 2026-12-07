package org.kitsu3ds.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import org.json.JSONObject
import java.io.File

/** The layout of ports this build runs; another number means "generate again". */
const val PORT_FORMAT = 1

/** How the two screens of the game are arranged. */
enum class ScreenLayout(val label: String) {
    /** One screen on each display where there are two, stacked otherwise. */
    Auto("Automático"),
    Stacked("Apiladas"),
    SideBySide("Lado a lado"),
    TopOnly("Solo superior"),
    TwoDisplays("Dos pantallas físicas"),
}

/** When the on-screen controls show. */
enum class TouchControls(val label: String) {
    Auto("Automático"),
    Always("Siempre"),
    Never("Nunca"),
}

/** What the user chose for one game; kept in the port's `settings.json`. */
data class PortSettings(
    val layout: ScreenLayout = ScreenLayout.Auto,
    /** 0 draws in software; 1..4 is the OpenGL internal resolution. */
    val scale: Int = 2,
    val touchControls: TouchControls = TouchControls.Auto,
    val favorite: Boolean = false,
    /** Milliseconds since the epoch; 0 if never played. */
    val lastPlayed: Long = 0,
)

/** A saved state of a game. Slot 0 is the one saved when leaving the game. */
data class SaveSlot(val slot: Int, val file: File, val savedAt: Long) {
    val thumbnail: File get() = File(file.parentFile, file.nameWithoutExtension + ".png")
}

/** Countries whose shops sold the American edition of a game. */
private val AMERICAS = setOf("US", "CA", "MX", "BR", "AR", "CL", "CO", "PE", "VE", "EC", "UY", "PY", "BO", "CR", "PA", "GT", "HN", "SV", "NI", "DO", "PR")

/** Where the box art of the game with product code [productCode] may be: see [Port.coverAddresses]. */
fun coverAddressesOf(productCode: String): List<String> {
    val id = productCode.substringAfterLast('-').uppercase()
    if (id.length != 4 || !id.all { it.isLetterOrDigit() }) return emptyList()
    val own = when (id.last()) {
        'E' -> "US"
        'J' -> "JA"
        'K' -> "KO"
        'D' -> "DE"
        'F' -> "FR"
        'S' -> "ES"
        'I' -> "IT"
        // One release for every region ('A') and the rest: the cover of where the device is.
        else -> if (java.util.Locale.getDefault().country in AMERICAS) "US" else "EN"
    }
    return listOf(own, "EN", "US", "JA").distinct().map { "https://art.gametdb.com/3ds/coverM/$it/$id.jpg" }
}

/**
 * The product code ("CTR-P-ECRE") of the cartridge image [stream] starts, or null if it is not
 * one. The image's header says at 0x120 where its first partition is, in units of 0x200 bytes,
 * and that partition's header has the code at 0x150, sixteen characters padded with zeros.
 */
fun productCodeOf(stream: java.io.InputStream): String? = runCatching {
    val input = java.io.DataInputStream(stream)
    val head = ByteArray(0x200)
    input.readFully(head)
    if (String(head, 0x100, 4, Charsets.US_ASCII) != "NCSD") return null
    val units = (0..3).fold(0L) { sum, i -> sum or ((head[0x120 + i].toLong() and 0xFF) shl (8 * i)) }
    var left = units * 0x200 - head.size
    if (left < 0 || left > (64L shl 20)) return null
    while (left > 0) {
        val skipped = input.skip(left)
        if (skipped <= 0) return null
        left -= skipped
    }
    val partition = ByteArray(0x200)
    input.readFully(partition)
    if (String(partition, 0x100, 4, Charsets.US_ASCII) != "NCCH") return null
    String(partition, 0x150, 16, Charsets.US_ASCII).trimEnd('\u0000').takeIf { it.isNotBlank() }
}.getOrNull()

/** A port in the library. */
data class Port(
    val dir: File,
    val title: String,
    val publisher: String?,
    val region: String?,
    val productCode: String,
    val programId: String,
    val format: Int,
    val romSize: Long,
    val hasIcon: Boolean,
    /** The box art was fetched ([coverFile] exists). */
    val hasCover: Boolean,
    /** Width over height of what the library shows for the game: the box art's, or a square. */
    val coverAspect: Float,
    val settings: PortSettings,
) {
    /** The game's box art, fetched from a public database of covers when the user allows it. */
    val coverFile: File get() = File(dir, "cover.jpg")

    fun cover(): Bitmap? = if (hasCover) BitmapFactory.decodeFile(coverFile.path) else null

    /**
     * Where the box art may be, most likely first: the database files covers under the four
     * characters that end the product code ("CTR-P-ECRE" -> "ECRE"), in a folder per language,
     * and the last character says which region the game was sold in.
     */
    fun coverAddresses(): List<String> = coverAddressesOf(productCode)

    val rom: File get() = File(dir, "rom.3ds")
    val saveFile: File get() = File(dir, "save.bin")
    val statesDir: File get() = File(dir, "states")
    val needsRegeneration: Boolean get() = format != PORT_FORMAT || !rom.exists()

    /** Two letters for the cover when the title has no icon. */
    val initials: String
        get() = title.split(' ', '-', ':').filter { it.isNotBlank() }.take(2)
            .joinToString("") { it.first().uppercase() }.ifEmpty { "?" }

    /**
     * The title's icon, enlarged when the port was made. A port made before icons were enlarged
     * still holds the title's own 48 pixels: the core writes it again, once.
     */
    fun icon(): Bitmap? {
        if (!hasIcon) return null
        val file = File(dir, "icon.png")
        val icon = BitmapFactory.decodeFile(file.path)
        if (icon != null && icon.width >= ENLARGED_ICON) return icon
        return if (Native.refreshIcon(dir.path)) BitmapFactory.decodeFile(file.path) ?: icon else icon
    }

    /** The cheats the user wrote for this game: names between square brackets, each followed by its lines of code. */
    val cheatsFile: File get() = File(dir, "cheats.txt")

    /** The names of the cheats that are on, one a line. */
    private val cheatsOnFile: File get() = File(dir, "cheats.on")

    fun cheatsText(): String = runCatching { cheatsFile.readText() }.getOrDefault("")

    fun cheatsOn(): Set<String> = runCatching { cheatsOnFile.readLines().filter { it.isNotBlank() }.toSet() }.getOrDefault(emptySet())

    fun saveCheats(text: String, on: Set<String>) {
        runCatching {
            cheatsFile.writeText(text)
            cheatsOnFile.writeText(on.joinToString("\n"))
        }
    }

    /** The cheats of [text] by name, each with its lines as written. */
    fun cheatsOf(text: String): List<Pair<String, String>> {
        val cheats = mutableListOf<Pair<String, StringBuilder>>()
        for (line in text.lines().map { it.trim() }) {
            if (line.startsWith("[") && line.endsWith("]")) cheats += line.substring(1, line.length - 1).trim() to StringBuilder()
            else cheats.lastOrNull()?.second?.appendLine(line)
        }
        return cheats.map { it.first to it.second.toString() }.filter { (_, code) -> code.lines().any { CHEAT_LINE.matches(it) } }
    }

    /** What the core is given: the cheats that are on, in the form they were written. */
    fun cheatsToRun(): String {
        val on = cheatsOn()
        return cheatsOf(cheatsText()).filter { it.first in on }.joinToString("\n") { "[${it.first}]\n${it.second}" }
    }

    fun slotFile(slot: Int): File = File(statesDir, if (slot == 0) "auto.state" else "slot$slot.state")

    fun slots(): List<SaveSlot> = (0..SLOTS).mapNotNull { slot ->
        slotFile(slot).takeIf { it.exists() }?.let { SaveSlot(slot, it, it.lastModified()) }
    }

    /** The most recent state, which "Reanudar" resumes from. */
    fun latestSlot(): SaveSlot? = slots().maxByOrNull { it.savedAt }

    companion object {
        private val CHEAT_LINE = Regex("[0-9A-Fa-f]{8}\\s+[0-9A-Fa-f]{8}")
        /** Numbered slots the user saves to (besides the automatic one). */
        const val SLOTS = 10

        /** Side, in pixels, from which an icon is taken to be the enlarged one. */
        const val ENLARGED_ICON = 96
    }
}

/** The library: the ports under the app's private `ports` folder, and the system files. */
class Library(context: Context) {
    val portsDir = File(context.filesDir, "ports").apply { mkdirs() }

    /** Where the user's files for the games go: in the app's folder that other apps and a computer can write to. */
    private val modsRoot: File? = context.getExternalFilesDir("mods")

    /**
     * The folder of a game's replaced files: those under its `romfs`, with the paths of the
     * game's own, are read in their place. Made when asked for, so the user finds it there.
     */
    fun modsDir(port: Port): File? = modsRoot?.let { File(it, port.programId) }?.also { File(it, "romfs").mkdirs() }
    private val systemDir = File(context.filesDir, "system").apply { mkdirs() }

    /** The console's shared font, which the user imports from their own console. */
    val sharedFont: File get() = File(systemDir, "shared_font.bin")

    fun ports(): List<Port> = portsDir.listFiles().orEmpty()
        .filter { it.isDirectory && !it.name.startsWith(".") }
        .mapNotNull(::read)
        .sortedBy { it.title.lowercase() }

    private fun read(dir: File): Port? = runCatching {
        val json = JSONObject(File(dir, "port.json").readText())
        Port(
            dir = dir,
            title = json.getString("title"),
            publisher = json.optString("publisher").takeIf { !json.isNull("publisher") },
            region = json.optString("region").takeIf { !json.isNull("region") },
            productCode = json.optString("product_code"),
            programId = json.optString("program_id"),
            format = json.optInt("format"),
            romSize = json.optLong("rom_size"),
            hasIcon = json.optBoolean("has_icon"),
            hasCover = File(dir, "cover.jpg").exists(),
            coverAspect = aspect(File(dir, "cover.jpg")),
            settings = readSettings(dir),
        )
    }.getOrNull()

    /** Width over height of a picture, read from its header; 1 if it is not there. */
    private fun aspect(picture: File): Float {
        if (!picture.exists()) return 1f
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(picture.path, bounds)
        return if (bounds.outWidth > 0 && bounds.outHeight > 0) (bounds.outWidth.toFloat() / bounds.outHeight).coerceIn(0.5f, 2f) else 1f
    }

    private fun readSettings(dir: File): PortSettings = runCatching {
        val json = JSONObject(File(dir, "settings.json").readText())
        PortSettings(
            layout = runCatching { ScreenLayout.valueOf(json.optString("screens")) }.getOrDefault(ScreenLayout.Auto),
            scale = json.optInt("scale", 2).coerceIn(0, 4),
            touchControls = TouchControls.entries.getOrElse(json.optInt("touch")) { TouchControls.Auto },
            favorite = json.optBoolean("favorite"),
            lastPlayed = json.optLong("last_played"),
        )
    }.getOrDefault(PortSettings())

    fun save(port: Port, settings: PortSettings): Port {
        val json = JSONObject()
            .put("screens", settings.layout.name)
            .put("scale", settings.scale)
            .put("touch", settings.touchControls.ordinal)
            .put("favorite", settings.favorite)
            .put("last_played", settings.lastPlayed)
        runCatching { File(port.dir, "settings.json").writeText(json.toString()) }
        return port.copy(settings = settings)
    }

    fun delete(port: Port) {
        port.dir.deleteRecursively()
    }
}

/** "hace 2 h", "hace 3 días", for a time in milliseconds since the epoch. */
fun ago(time: Long, now: Long = System.currentTimeMillis()): String {
    val minutes = (now - time) / 60_000
    return when {
        minutes < 1 -> "ahora mismo"
        minutes < 60 -> "hace $minutes min"
        minutes < 60 * 24 -> "hace ${minutes / 60} h"
        else -> "hace ${minutes / (60 * 24)} días"
    }
}

/** A size in bytes for people. */
fun megabytes(bytes: Long): String =
    if (bytes >= 1L shl 30) "%.1f GB".format(bytes / (1L shl 30).toDouble())
    else "${bytes / (1L shl 20)} MB"
