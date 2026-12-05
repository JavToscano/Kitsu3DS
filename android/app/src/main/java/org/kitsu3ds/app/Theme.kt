package org.kitsu3ds.app

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** The design's colours. */
object Ink {
    val Ground = Color(0xFFEBEBEB)
    val Text = Color(0xFF232323)
    val Soft = Color(0xFF3D3D3D)
    val Line = Color(0xFFC7C7C7)
    val Track = Color(0xFFE6E6E6)
    val Accent = Color(0xFF2D2D2D)
    val AccentEdge = Color(0xFF111111)
    val AccentInk = Color(0xFF006E9A)
    val Ring = Color(0xFF00C3E3)
    val AccentTint = Color(0x2600C3E3)
    val AccentLine = Color(0x9900C3E3)
    val Focus = Color(0xFF04A094)
    val Good = Color(0xFF0C8411)
    val GoodTint = Color(0x140BAA12)
    val GoodLine = Color(0x470BAA12)
    val Warn = Color(0xFF7A5D00)
    val WarnTint = Color(0x1AD8AD01)
    val WarnLine = Color(0x59D8AD01)
    val NeutralTint = Color(0x0F3D3D3D)
    val NeutralLine = Color(0x383D3D3D)
    val Bad = Color(0xFFB3261E)
    val Screen = Color(0xFF232323)

    /** Cover colours for titles without an icon, picked by the title. */
    val Covers = listOf(Color(0xFF6FD0E8), Color(0xFF7BE0B5), Color(0xFFFFC857), Color(0xFFFF8FAB), Color(0xFF4CC9F0), Color(0xFF9BE564))
}

/**
 * The design asks for Nunito. The font file is not in the repository yet, so the system's
 * sans-serif stands in; adding `res/font/nunito.ttf` and naming it here is the whole change.
 */
val KitsuFont: FontFamily = FontFamily.SansSerif

/** Text in the design's type. */
@Composable
fun Label(
    text: String,
    modifier: Modifier = Modifier,
    size: TextUnit = 14.sp,
    weight: FontWeight = FontWeight.Medium,
    color: Color = Ink.Text,
    maxLines: Int = Int.MAX_VALUE,
) {
    BasicText(
        text = text,
        modifier = modifier,
        style = TextStyle(color = color, fontSize = size, fontWeight = weight, fontFamily = KitsuFont, lineHeight = size * 1.4f),
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
    )
}

/** Something that can be pressed, with the design's focus ring for controllers and keyboards. */
@Composable
fun Modifier.pressable(
    shape: Shape,
    description: String? = null,
    enabled: Boolean = true,
    onClick: () -> Unit,
): Modifier {
    val source = remember { MutableInteractionSource() }
    val focused by source.collectIsFocusedAsState()
    return this
        .then(if (focused) Modifier.border(2.dp, Ink.Focus, shape) else Modifier)
        .clip(shape)
        .clickable(interactionSource = source, indication = androidx.compose.foundation.LocalIndication.current, enabled = enabled, role = Role.Button, onClick = onClick)
        .then(if (description != null) Modifier.semantics { contentDescription = description } else Modifier)
}

/** The filled button with the darker lower edge. */
@Composable
fun PrimaryButton(text: String, modifier: Modifier = Modifier, icon: ImageVector? = null, enabled: Boolean = true, onClick: () -> Unit) {
    val shape = RoundedCornerShape(14.dp)
    Box(
        modifier
            .defaultMinSize(minHeight = 44.dp)
            .background(if (enabled) Ink.AccentEdge else Ink.Line, shape)
            .pressable(shape, enabled = enabled, onClick = onClick)
            .padding(bottom = 4.dp)
            .background(if (enabled) Ink.Accent else Ink.Line, shape),
        contentAlignment = Alignment.Center,
    ) {
        Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (icon != null) Icon(icon, Color.White, 14.dp)
            Label(text, weight = FontWeight.Bold, color = Color.White, maxLines = 1)
        }
    }
}

/** The white, outlined button. */
@Composable
fun OutlineButton(text: String, modifier: Modifier = Modifier, selected: Boolean = false, height: Dp = 44.dp, onClick: () -> Unit) {
    val shape = RoundedCornerShape(14.dp)
    Box(
        modifier
            .height(height)
            .background(if (selected) Ink.AccentTint else Color.White, shape)
            .border(1.dp, if (selected) Ink.Ring else Ink.Line, shape)
            .pressable(shape, onClick = onClick)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Label(text, weight = if (selected) FontWeight.SemiBold else FontWeight.Medium, color = if (selected) Ink.AccentInk else Ink.Text, maxLines = 1)
    }
}

/** A round, borderless button holding an icon. */
@Composable
fun IconButton(icon: ImageVector, description: String, modifier: Modifier = Modifier, outlined: Boolean = false, tint: Color = Ink.Text, onClick: () -> Unit) {
    Box(
        modifier
            .size(44.dp)
            .then(if (outlined) Modifier.background(Color.White, CircleShape).border(1.dp, Ink.Line, CircleShape) else Modifier)
            .pressable(CircleShape, description, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { Icon(icon, tint, 20.dp) }
}

/** The kinds of status pill. */
enum class Tone { Good, Warn, Accent, Neutral }

@Composable
fun Pill(text: String, tone: Tone, modifier: Modifier = Modifier) {
    val (ground, line, ink) = when (tone) {
        Tone.Good -> Triple(Ink.GoodTint, Ink.GoodLine, Ink.Good)
        Tone.Warn -> Triple(Ink.WarnTint, Ink.WarnLine, Ink.Warn)
        Tone.Accent -> Triple(Ink.AccentTint, Ink.AccentLine, Ink.AccentInk)
        Tone.Neutral -> Triple(Ink.NeutralTint, Ink.NeutralLine, Ink.Text)
    }
    val shape = RoundedCornerShape(999.dp)
    Label(
        text,
        modifier.background(ground, shape).border(1.dp, line, shape).padding(horizontal = 8.dp, vertical = 2.dp),
        size = 12.sp, weight = FontWeight.SemiBold, color = ink, maxLines = 1,
    )
}

/** The white card with the soft shadow. */
@Composable
fun Card(modifier: Modifier = Modifier, selected: Boolean = false, padding: PaddingValues = PaddingValues(0.dp), content: @Composable ColumnScope.() -> Unit) {
    val shape = RoundedCornerShape(20.dp)
    Column(
        modifier
            .shadow(6.dp, shape, ambientColor = Color(0x0F000000), spotColor = Color(0x1F000000))
            .background(Color.White, shape)
            .then(if (selected) Modifier.border(2.dp, Ink.Ring, shape) else Modifier)
            .clip(shape)
            .padding(padding),
        content = content,
    )
}

/** A line icon from the path data of the design's SVGs (24x24 unless said otherwise). */
fun lineIcon(path: String, filled: Boolean = false, viewport: Float = 24f): ImageVector =
    ImageVector.Builder(defaultWidth = 24.dp, defaultHeight = 24.dp, viewportWidth = viewport, viewportHeight = viewport)
        .addPath(
            pathData = addPathNodes(path),
            fill = if (filled) SolidColor(Color.Black) else null,
            stroke = if (filled) null else SolidColor(Color.Black),
            strokeLineWidth = 2f,
            strokeLineCap = StrokeCap.Round,
            strokeLineJoin = StrokeJoin.Round,
            pathFillType = PathFillType.NonZero,
        ).build()

object Icons {
    val Plus = lineIcon("M12 5v14M5 12h14")
    val Search = lineIcon("M11 11m-7 0a7 7 0 1 0 14 0a7 7 0 1 0 -14 0M20 20l-3.5-3.5")
    val Play = lineIcon("M6 4l14 8-14 8z", filled = true)
    val Grid = lineIcon("M4 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM15 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM4 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1zM15 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1z")
    val Box = lineIcon("M21 8l-9-5-9 5v8l9 5 9-5zM3 8l9 5 9-5M12 13v8")
    val Sliders = lineIcon("M4 6h8M18 6h2M4 12h2M12 12h8M4 18h10M15 6m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0M9 12m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0M17 18m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0")
    val Back = lineIcon("M15 18l-6-6 6-6")
    val Star = lineIcon("M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1L3.2 9.5l6.1-.9z")
    val StarFilled = lineIcon("M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1L3.2 9.5l6.1-.9z", filled = true)
    val Menu = lineIcon("M4 6h16M4 12h16M4 18h16")
    val Save = lineIcon("M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2zM17 21v-8H7v8M7 3v5h8")
    val Load = lineIcon("M12 3v12M12 15l-4-4M12 15l4-4M4 17v3h16v-3")
    val Fast = lineIcon("M5 5l7 7-7 7zM13 5l7 7-7 7z")
    val Swap = lineIcon("M7 4v16M7 20l-3-3M7 20l3-3M17 20V4M17 4l-3 3M17 4l3 3")
    val Up = lineIcon("M18 15l-6-6-6 6")
    val Down = lineIcon("M6 9l6 6 6-6")
    val Left = lineIcon("M15 18l-6-6 6-6")
    val Right = lineIcon("M9 18l6-6-6-6")
    val Trash = lineIcon("M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13")
    val Fox = lineIcon("M4 5l7 5h10l7-5v13c0 6-5 10-12 10S4 24 4 18z", filled = true, viewport = 32f)
}

@Composable
fun Icon(icon: ImageVector, tint: Color, size: Dp, modifier: Modifier = Modifier) {
    Image(rememberVectorPainter(icon), contentDescription = null, modifier = modifier.size(size), colorFilter = ColorFilter.tint(tint))
}

/** The fox mark: the head in the accent colour with white eyes and nose. */
@Composable
fun FoxMark(size: Dp) {
    Box(Modifier.size(size).drawBehind {
        val unit = this.size.width / 32f
        scale(unit, unit, pivot = Offset.Zero) {
            drawPath(remember32(FOX_HEAD), Ink.Accent)
            drawCircle(Color.White, 1.8f, Offset(12f, 18f))
            drawCircle(Color.White, 1.8f, Offset(20f, 18f))
            drawPath(remember32("M14.5 22.5h3L16 24z"), Color.White)
        }
    })
}

private const val FOX_HEAD = "M4 5l7 5h10l7-5v13c0 6-5 10-12 10S4 24 4 18z"
private val parsed = HashMap<String, Path>()
private fun remember32(data: String): Path = parsed.getOrPut(data) { PathParser().parsePathString(data).toPath() }

/** The shapes scattered over the ground: `(path, x, y, rotation, scale)` in a 170x170 tile. */
private val doodles = listOf(
    Doodle("M6 12h4M8 10v4M15 11h.01M18 13h.01M17.3 5H6.7a4 4 0 0 0-3.9 3.2l-1.6 8A3 3 0 0 0 4.1 20c1 0 1.9-.5 2.4-1.3L8 16h8l1.5 2.7c.5.8 1.4 1.3 2.4 1.3a3 3 0 0 0 2.9-3.8l-1.6-8A4 4 0 0 0 17.3 5z", 6f, 8f, -14f, 1.7f),
    Doodle("M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1L3.2 9.5l6.1-.9z", 112f, 14f, 10f, 1.2f),
    Doodle("M12 20s-7-4.6-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.4-7 10-7 10z", 70f, 78f, -8f, 1.2f),
    Doodle("M9 3h6v6h6v6h-6v6H9v-6H3V9h6z", 124f, 104f, 0f, 1f),
    Doodle("M12 5l7 12H5z", 14f, 112f, 0f, 1f),
    Doodle("M86 143a7 7 0 1 0 0 14a7 7 0 1 0 0 -14M146 150l12 12M158 150l-12 12", 0f, 0f, 0f, 1f),
)

private class Doodle(data: String, val x: Float, val y: Float, val rotation: Float, val scale: Float) {
    val path: Path by lazy { PathParser().parsePathString(data).toPath() }
}

/** The ground of every screen: the grey of the design with its white doodles. */
fun Modifier.ground(): Modifier = this.background(Ink.Ground).drawBehind { drawDoodles() }

private fun DrawScope.drawDoodles() {
    val tile = 170.dp.toPx()
    val unit = tile / 170f
    var ty = 0f
    while (ty < size.height) {
        var tx = 0f
        while (tx < size.width) {
            for (d in doodles) {
                translate(tx + d.x * unit, ty + d.y * unit) {
                    rotate(d.rotation, pivot = Offset.Zero) {
                        scale(d.scale * unit, d.scale * unit, pivot = Offset.Zero) {
                            drawPath(d.path, Color.White, style = Stroke(width = 2f / d.scale, cap = StrokeCap.Round, join = StrokeJoin.Round))
                        }
                    }
                }
            }
            tx += tile
        }
        ty += tile
    }
}

/** A cover: the title's icon, or its initials on a colour picked by the title. */
@Composable
fun Cover(port: Port, modifier: Modifier = Modifier, shape: Shape = RoundedCornerShape(0.dp), textSize: TextUnit = 24.sp) {
    val icon = remember(port.dir, port.hasIcon, port.hasCover) { port.cover() ?: port.icon() }
    val colour = Ink.Covers[(port.title.hashCode() and 0x7FFFFFFF) % Ink.Covers.size]
    Box(modifier.clip(shape).background(colour), contentAlignment = Alignment.Center) {
        if (icon != null) {
            Image(
                bitmap = icon.asImageBitmap(),
                contentDescription = null,
                modifier = Modifier.matchParentSize(),
                contentScale = androidx.compose.ui.layout.ContentScale.Crop,
                filterQuality = androidx.compose.ui.graphics.FilterQuality.Medium,
            )
        } else {
            Label(port.initials, size = textSize, weight = FontWeight.ExtraBold)
        }
    }
}
