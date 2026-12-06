package org.kitsu3ds.app

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** What the screens ask the activity to do. */
class Actions(val pickRom: () -> Unit, val pickFont: () -> Unit)

enum class Filter(val label: String) { All("Todos"), Recent("Recientes"), Favorites("Favoritos") }

/** The ports a search and a filter leave, in the order the filter shows them. */
fun shown(ports: List<Port>, query: String, filter: Filter): List<Port> {
    val matching = ports.filter { it.title.contains(query.trim(), ignoreCase = true) }
    return when (filter) {
        Filter.All -> matching
        Filter.Recent -> matching.filter { it.settings.lastPlayed > 0 }.sortedByDescending { it.settings.lastPlayed }
        Filter.Favorites -> matching.filter { it.settings.favorite }
    }
}

@Composable
fun SearchField(query: String, onChange: (String) -> Unit, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(14.dp)
    Row(
        modifier.height(44.dp).background(Color.White, shape).border(1.dp, Ink.Line, shape).padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(Icons.Search, Ink.Soft, 18.dp)
        Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
            if (query.isEmpty()) Label("Buscar en tu biblioteca", color = Ink.Soft, maxLines = 1)
            BasicTextField(
                value = query,
                onValueChange = onChange,
                singleLine = true,
                textStyle = TextStyle(color = Ink.Text, fontSize = 14.sp, fontFamily = KitsuFont),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
fun FilterBar(filter: Filter, onChange: (Filter) -> Unit, modifier: Modifier = Modifier) {
    Row(modifier.background(Ink.Track, RoundedCornerShape(14.dp)).padding(4.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        for (option in Filter.entries) {
            val chosen = option == filter
            val shape = RoundedCornerShape(6.dp)
            Box(
                Modifier.weight(1f).height(36.dp)
                    .then(if (chosen) Modifier.shadow(1.dp, shape).background(Color.White, shape) else Modifier)
                    .pressable(shape) { onChange(option) },
                contentAlignment = Alignment.Center,
            ) {
                Label(option.label, weight = if (chosen) FontWeight.SemiBold else FontWeight.Medium, color = if (chosen) Ink.Text else Ink.Soft)
            }
        }
    }
}

/** The pill that says whether a port can be played as it is. */
@Composable
fun PortPill(port: Port) {
    if (port.needsRegeneration) Pill("Generar de nuevo", Tone.Warn) else Pill("Port v${port.format} · Listo", Tone.Good)
}

/** How a port draws 3D, for a pill. */
fun rendererName(settings: PortSettings): String =
    if (settings.scale == 0) "Software" else "OpenGL ES · ${settings.scale}x"

@Composable
fun BottomNav(state: AppState) {
    Row(Modifier.fillMaxWidth().shadow(4.dp).background(Color.White)) {
        for ((tab, icon) in listOf(Tab.Library to Icons.Grid, Tab.Ports to Icons.Box, Tab.Settings to Icons.Sliders)) {
            val chosen = state.tab == tab
            val colour = if (chosen) Ink.AccentInk else Ink.Soft
            Column(
                Modifier.weight(1f).height(64.dp).pressable(RoundedCornerShape(0.dp)) { state.tab = tab },
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
            ) {
                Icon(icon, colour, 22.dp)
                Label(tab.label, size = 12.sp, weight = if (chosen) FontWeight.SemiBold else FontWeight.Medium, color = colour)
            }
        }
    }
}

/** One window: the three tabs, or the detail of a port over them. */
@Composable
fun Home(state: AppState, actions: Actions) {
    val detail = state.port(state.detail)
    if (detail != null) {
        DetailScreen(state, detail)
        return
    }
    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f)) {
            when (state.tab) {
                Tab.Library -> LibraryScreen(state, actions)
                Tab.Ports -> PortsScreen(state, actions)
                Tab.Settings -> SettingsScreen(state, actions)
            }
        }
        BottomNav(state)
    }
}

@Composable
fun LibraryScreen(state: AppState, actions: Actions) {
    var query by rememberSaveable { mutableStateOf("") }
    var filter by rememberSaveable { mutableStateOf(Filter.All) }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            FoxMark(32.dp)
            Label("Kitsu3DS", Modifier.weight(1f), size = 20.sp, weight = FontWeight.ExtraBold)
            IconButton(Icons.Plus, "Añadir juego", outlined = true) {
                state.tab = Tab.Ports
                actions.pickRom()
            }
        }
        Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            SearchField(query, { query = it }, Modifier.fillMaxWidth())
            FilterBar(filter, { filter = it }, Modifier.fillMaxWidth())
        }
        Column(
            Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (state.ports.isEmpty()) {
                EmptyLibrary(state, actions)
                return@Column
            }
            val latest = state.ports.filter { it.settings.lastPlayed > 0 && !it.needsRegeneration }.maxByOrNull { it.settings.lastPlayed }
            if (latest != null && query.isBlank() && filter == Filter.All) ContinueCard(state, latest)
            val ports = shown(state.ports, query, filter)
            Label("Biblioteca · ${ports.size} ${if (ports.size == 1) "juego" else "juegos"}", size = 16.sp, weight = FontWeight.SemiBold)
            if (ports.isEmpty()) Label("Ningún juego coincide.", color = Ink.Soft)
            for (row in ports.chunked(2)) {
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    for (port in row) PortCard(port, Modifier.weight(1f)) { state.detail = port.dir }
                    if (row.size == 1) Spacer(Modifier.weight(1f))
                }
            }
        }
    }
}

@Composable
private fun EmptyLibrary(state: AppState, actions: Actions) {
    Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Label("Tu biblioteca está vacía", size = 16.sp, weight = FontWeight.SemiBold)
            Label("Genera un port a partir de tu propia copia descifrada de un juego (.3ds). Todo se hace en este dispositivo.", color = Ink.Soft)
            PrimaryButton("Generar un port", icon = Icons.Plus) {
                state.tab = Tab.Ports
                actions.pickRom()
            }
        }
    }
}

@Composable
private fun ContinueCard(state: AppState, port: Port) {
    val slot = remember(port.dir, state.revision) { port.latestSlot() }
    Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Cover(port, Modifier.size(64.dp), RoundedCornerShape(14.dp), 20.sp)
            Column(Modifier.weight(1f)) {
                Label("Continuar", size = 12.sp, color = Ink.Soft)
                Label(port.title, size = 16.sp, weight = FontWeight.SemiBold, maxLines = 1)
                Label(
                    if (slot != null) "Estado guardado · ${ago(slot.savedAt)}" else "Jugado ${ago(port.settings.lastPlayed)}",
                    size = 12.sp, color = Ink.Soft, maxLines = 1,
                )
            }
            PrimaryButton(if (slot != null) "Reanudar" else "Jugar", icon = Icons.Play, enabled = !state.starting) { state.play(port, slot) }
        }
    }
}

@Composable
fun PortCard(port: Port, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Card(modifier.pressable(RoundedCornerShape(20.dp), onClick = onClick)) {
        Cover(port, if (port.hasCover) Modifier.fillMaxWidth().aspectRatio(port.coverAspect) else Modifier.fillMaxWidth().height(128.dp))
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Label(port.title, weight = FontWeight.SemiBold, maxLines = 2)
            PortPill(port)
        }
    }
}

@Composable
fun PortsScreen(state: AppState, actions: Actions) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Label("Ports", size = 20.sp, weight = FontWeight.ExtraBold)
        Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Label("Generar un port", size = 16.sp, weight = FontWeight.SemiBold)
                Label(
                    "Elige tu propia copia descifrada del juego (.3ds). Kitsu3DS la comprueba, prepara el juego y lo añade a la biblioteca, todo en este dispositivo.",
                    color = Ink.Soft,
                )
                val running = state.generation?.let { !it.finished && it.error == null } == true
                PrimaryButton(if (running) "Generando…" else "Elegir archivo", icon = Icons.Plus, enabled = !running, onClick = actions.pickRom)
                state.generation?.let { now -> GenerationProgress(now, state.ports.firstOrNull { it.dir == now.dir }) }
                Label(
                    "El código del juego se traduce a código nativo del dispositivo mientras se juega; lo que el traductor aún no conoce lo ejecuta el intérprete. La traducción todavía no se guarda en el port: se rehace en cada sesión.",
                    size = 12.sp, color = Ink.Soft,
                )
            }
        }
        if (state.ports.isNotEmpty()) Label("En este dispositivo · ${state.ports.size}", size = 16.sp, weight = FontWeight.SemiBold)
        for (port in state.ports) {
            Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(12.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Cover(port, Modifier.size(56.dp), RoundedCornerShape(14.dp), 18.sp)
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Label(port.title, weight = FontWeight.SemiBold, maxLines = 1)
                        Label("${port.productCode} · ${megabytes(port.romSize)}", size = 12.sp, color = Ink.Soft, maxLines = 1)
                        PortPill(port)
                    }
                    IconButton(Icons.Trash, "Borrar ${port.title}", tint = Ink.Bad) { state.askDelete(port) }
                }
            }
        }
    }
}

@Composable
private fun GenerationProgress(generation: Generation, port: Port?) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Forging(generation, port)
        GENERATION_STAGES.forEachIndexed { index, name ->
            val done = generation.finished || index < generation.stage
            val current = !generation.finished && index == generation.stage
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                val failed = current && generation.error != null
                Box(
                    Modifier.size(12.dp).background(
                        when {
                            failed -> Ink.Bad
                            done -> Ink.Good
                            current -> Ink.Ring
                            else -> Ink.Line
                        },
                        RoundedCornerShape(6.dp),
                    )
                )
                Label(
                    if (current && generation.fraction > 0f && generation.error == null) "$name · ${(generation.fraction * 100).toInt()} %" else name,
                    weight = if (current) FontWeight.SemiBold else FontWeight.Medium,
                    color = if (done || current) Ink.Text else Ink.Soft,
                )
            }
        }
        if (!generation.finished && generation.error == null) {
            val overall = (generation.stage + generation.fraction.coerceIn(0f, 1f)) / GENERATION_STAGES.size
            Box(Modifier.fillMaxWidth().height(8.dp).background(Ink.Track, RoundedCornerShape(4.dp))) {
                Box(Modifier.fillMaxWidth(overall.coerceIn(0.02f, 1f)).height(8.dp).background(Ink.Ring, RoundedCornerShape(4.dp)))
            }
        }
        generation.error?.let { Label("No se generó el port: $it", color = Ink.Bad) }
        if (generation.finished) Label("Port generado. Ya está en tu biblioteca.", color = Ink.Good, weight = FontWeight.SemiBold)
    }
}

@Composable
fun SettingsScreen(state: AppState, actions: Actions) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Label("Ajustes", size = 20.sp, weight = FontWeight.ExtraBold)
        Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Label("Sistema", size = 16.sp, weight = FontWeight.SemiBold)
                SettingRow(
                    "Fuente compartida de la consola",
                    "Los juegos dibujan su texto con ella (shared_font.bin, de tu propia consola).",
                ) {
                    Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (state.fontPresent) Pill("Instalada", Tone.Good) else Pill("Falta", Tone.Warn)
                        OutlineButton(if (state.fontPresent) "Cambiar" else "Importar", height = 36.dp, onClick = actions.pickFont)
                    }
                }
            }
        }
        Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Label("Biblioteca", size = 16.sp, weight = FontWeight.SemiBold)
                SettingRow(
                    "Descargar carátulas",
                    "Busca la carátula de cada juego en GameTDB (gametdb.com) por su código de producto, que es lo único que se envía. Sin esto se muestra el icono del propio juego.",
                ) { OutlineButton(if (state.fetchCovers) "Activado" else "Desactivado", selected = state.fetchCovers, height = 36.dp) { state.toggleFetchCovers() } }
            }
        }
        Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Label("Pantallas", size = 16.sp, weight = FontWeight.SemiBold)
                SettingRow(
                    "Segunda pantalla",
                    if (state.secondDisplay) "Kitsu3DS usa las dos pantallas de este dispositivo." else "Este dispositivo muestra una sola pantalla.",
                ) { if (state.secondDisplay) Pill("Detectada", Tone.Good) else Pill("No hay", Tone.Neutral) }
                SettingRow(
                    "Intercambiar las pantallas",
                    "Cambia qué pantalla física muestra la parte superior y cuál la táctil.",
                ) { OutlineButton(if (state.swapDisplays) "Intercambiadas" else "Normal", selected = state.swapDisplays, height = 36.dp) { state.toggleSwapDisplays() } }
                SettingRow(
                    "Mando",
                    "Con un mando conectado, los controles táctiles en \"Automático\" se ocultan.",
                ) { if (state.controllerConnected) Pill("Conectado", Tone.Good) else Pill("Sin mando", Tone.Neutral) }
            }
        }
        Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Label("Acerca de", size = 16.sp, weight = FontWeight.SemiBold)
                Label("Kitsu3DS ${BuildInfo.VERSION}", color = Ink.Soft)
                Label(
                    "El código de los juegos se traduce a código nativo sobre la marcha, y una parte aún se interpreta, así que la velocidad depende mucho del dispositivo. La palanca analógica se envía como cruceta.",
                    size = 12.sp, color = Ink.Soft,
                )
            }
        }
    }
}

@Composable
private fun SettingRow(title: String, text: String, trailing: @Composable () -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Column(Modifier.weight(1f)) {
            Label(title)
            Label(text, size = 12.sp, color = Ink.Soft)
        }
        trailing()
    }
}

@Composable
fun DetailScreen(state: AppState, port: Port) {
    var managing by rememberSaveable(port.dir) { mutableStateOf(false) }
    val slots = remember(port.dir, state.revision, state.session) { port.slots() }
    val latest = slots.maxByOrNull { it.savedAt }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(start = 8.dp, end = 8.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            IconButton(Icons.Back, "Volver") { state.detail = null }
            Label("Detalle", Modifier.weight(1f), size = 16.sp, weight = FontWeight.SemiBold)
            IconButton(
                if (port.settings.favorite) Icons.StarFilled else Icons.Star,
                if (port.settings.favorite) "Quitar de favoritos" else "Marcar como favorito",
            ) { state.update(port, port.settings.copy(favorite = !port.settings.favorite)) }
        }
        Column(
            Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                Cover(port, Modifier.width(120.dp).aspectRatio(port.coverAspect), RoundedCornerShape(20.dp), 28.sp)
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Label(port.title, size = 20.sp, weight = FontWeight.ExtraBold, maxLines = 3)
                    Label(listOfNotNull(port.publisher, port.region, "2 pantallas").joinToString(" · "), size = 12.sp, color = Ink.Soft)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        PortPill(port)
                        Pill(rendererName(port.settings), Tone.Accent)
                    }
                }
            }
            PrimaryButton(
                if (state.starting) "Cargando…" else if (latest != null) "Reanudar" else "Jugar",
                Modifier.fillMaxWidth(), icon = Icons.Play, enabled = !state.starting,
            ) { state.play(port, latest) }
            if (latest != null) OutlineButton("Empezar desde el inicio del juego", Modifier.fillMaxWidth()) { state.play(port, null) }
            if (!state.fontPresent) {
                Label("Falta la fuente compartida de la consola (Ajustes): sin ella los juegos no pueden dibujar su texto.", size = 12.sp, color = Ink.Warn)
            }
            GameSettings(state, port, slots, managing) { managing = !managing }
        }
    }
}

/** The card "Ajustes de este juego", shared by the phone's detail screen and the two-screen one. */
@Composable
fun GameSettings(state: AppState, port: Port, slots: List<SaveSlot>, managing: Boolean, onManage: () -> Unit) {
    val settings = port.settings
    Card(Modifier.fillMaxWidth(), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
        Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Label("Ajustes de este juego", size = 16.sp, weight = FontWeight.SemiBold)
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Label("Diseño de pantallas")
                for (row in ScreenLayout.entries.chunked(2)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for (layout in row) {
                            OutlineButton(layout.label, Modifier.weight(1f), selected = settings.layout == layout) {
                                state.update(port, settings.copy(layout = layout))
                            }
                        }
                    }
                }
                Label("En un dispositivo de dos pantallas, \"Dos pantallas físicas\" envía cada pantalla a su display.", size = 12.sp, color = Ink.Soft)
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Label("Resolución interna")
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    for (scale in 0..4) {
                        OutlineButton(if (scale == 0) "SW" else "${scale}x", Modifier.weight(1f), selected = settings.scale == scale) {
                            state.update(port, settings.copy(scale = scale))
                        }
                    }
                }
                Label(
                    if (settings.scale == 0) "Software · 400 × 240, sin usar la tarjeta gráfica"
                    else "OpenGL ES · ${settings.scale}x · ${400 * settings.scale} × ${240 * settings.scale}",
                    size = 12.sp, color = Ink.Soft,
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f)) {
                    Label("Controles táctiles")
                    Label("En \"Automático\" se ocultan al conectar un mando", size = 12.sp, color = Ink.Soft)
                }
                OutlineButton(settings.touchControls.label, height = 36.dp) {
                    val next = TouchControls.entries[(settings.touchControls.ordinal + 1) % TouchControls.entries.size]
                    state.update(port, settings.copy(touchControls = next))
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f)) {
                    Label("Estados guardados")
                    val latest = slots.maxByOrNull { it.savedAt }
                    Label(
                        "${slots.count { it.slot > 0 }} de ${Port.SLOTS} ranuras" + (latest?.let { " · último ${ago(it.savedAt)}" } ?: ""),
                        size = 12.sp, color = Ink.Soft,
                    )
                }
                OutlineButton(if (managing) "Cerrar" else "Gestionar", height = 36.dp, onClick = onManage)
            }
            if (managing) {
                if (slots.isEmpty()) Label("Todavía no hay estados guardados de este juego.", size = 12.sp, color = Ink.Soft)
                for (slot in slots) SlotRow(state, port, slot)
            }
        }
    }
}

@Composable
private fun SlotRow(state: AppState, port: Port, slot: SaveSlot) {
    val picture = remember(slot.file, slot.savedAt) { BitmapFactory.decodeFile(slot.thumbnail.path) }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Box(Modifier.width(80.dp).aspectRatio(400f / 240f).clip(RoundedCornerShape(8.dp)).background(Ink.Screen)) {
            if (picture != null) Image(picture.asImageBitmap(), contentDescription = null, modifier = Modifier.fillMaxSize())
        }
        Column(Modifier.weight(1f)) {
            Label(if (slot.slot == 0) "Automático (al salir)" else "Ranura ${slot.slot}", weight = FontWeight.SemiBold)
            Label(ago(slot.savedAt), size = 12.sp, color = Ink.Soft)
        }
        OutlineButton("Cargar", height = 36.dp) { state.play(port, slot) }
        IconButton(Icons.Trash, "Borrar el estado", tint = Ink.Bad) {
            state.question = Question(
                "Borrar el estado guardado",
                "Se borra ${if (slot.slot == 0) "el estado automático" else "la ranura ${slot.slot}"} de ${port.title}. La partida guardada dentro del juego no se toca.",
                "Borrar",
            ) {
                slot.file.delete()
                slot.thumbnail.delete()
                state.refresh()
            }
        }
    }
}

/** A message or a question over whatever is on screen. */
@Composable
fun Overlays(state: AppState) {
    val question = state.question
    val message = state.message
    if (question == null && message == null) return
    Box(Modifier.fillMaxSize().background(Color(0x99000000)).pressable(RoundedCornerShape(0.dp)) {}, contentAlignment = Alignment.Center) {
        Card(Modifier.padding(24.dp).widthIn(max = 420.dp), padding = androidx.compose.foundation.layout.PaddingValues(16.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (question != null) {
                    Label(question.title, size = 16.sp, weight = FontWeight.SemiBold)
                    Label(question.text, color = Ink.Soft)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlineButton("Cancelar", Modifier.weight(1f)) { state.question = null }
                        PrimaryButton(question.confirm, Modifier.weight(1f)) {
                            state.question = null
                            question.action()
                        }
                    }
                } else if (message != null) {
                    Label(message)
                    PrimaryButton("Entendido", Modifier.fillMaxWidth()) { state.message = null }
                }
            }
        }
    }
}

object BuildInfo {
    const val VERSION = "0.0.1"
}
