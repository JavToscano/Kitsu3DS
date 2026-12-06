package org.kitsu3ds.app

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

private val BlankWidth = 96.dp
private val BlankHeight = 110.dp
private val BlankShape = RoundedCornerShape(topStart = 8.dp, topEnd = 18.dp, bottomStart = 5.dp, bottomEnd = 5.dp)

/**
 * A port being generated, as a blank cartridge that fills with a cartridge's grey from the bottom as the work goes
 * on: it floats, a light passes over what is filled and sparks rise beside it. When the
 * port is done it settles with a bounce; if it fails it stops where it was. The cartridge's
 * label is the game's cover as soon as it has been fetched, and it fills as well: grey above
 * what is done, in its colours below.
 */
@Composable
fun Forging(generation: Generation, port: Port?, modifier: Modifier = Modifier) {
    val working = !generation.finished && generation.error == null
    val overall = if (generation.finished) 1f
    else (generation.stage + generation.fraction.coerceIn(0f, 1f)) / GENERATION_STAGES.size
    val filled by animateFloatAsState(overall.coerceIn(0f, 1f), tween(400, easing = FastOutSlowInEasing), label = "filled")
    val motion = rememberInfiniteTransition(label = "forging")
    val float by motion.animateFloat(-1f, 1f, infiniteRepeatable(tween(1100, easing = FastOutSlowInEasing), RepeatMode.Reverse), label = "float")
    val sweep by motion.animateFloat(0f, 1f, infiniteRepeatable(tween(1500, easing = LinearEasing)), label = "sweep")
    val rise by motion.animateFloat(0f, 1f, infiniteRepeatable(tween(1800, easing = LinearEasing)), label = "rise")
    // The bounce when it is done.
    val settle = remember { Animatable(1f) }
    LaunchedEffect(generation.finished) {
        if (generation.finished) {
            settle.snapTo(0.86f)
            settle.animateTo(1f, spring(dampingRatio = 0.4f, stiffness = 500f))
        }
    }
    // The grey of the cartridges: filled, it is one of them.
    val ink = if (generation.error != null) Ink.Bad else Ink.Soft
    Box(modifier.fillMaxWidth().height(BlankHeight + 28.dp), contentAlignment = Alignment.Center) {
        if (working) {
            // Sparks: three on each side, each a third of the way behind the one before.
            for (side in listOf(-1, 1)) for (k in 0 until 3) {
                val t = (rise + k / 3f) % 1f
                Box(
                    Modifier
                        .offset(x = (BlankWidth / 2 + 14.dp + 9.dp * k) * side, y = (BlankHeight / 2) * (1f - 2f * t))
                        .graphicsLayer { alpha = (1f - t) * 0.9f; scaleX = 1f - 0.5f * t; scaleY = 1f - 0.5f * t }
                        .size(6.dp)
                        .background(Ink.Ring, RoundedCornerShape(3.dp))
                )
            }
        }
        Box(
            Modifier
                .offset(y = if (working) 4.dp * float else 0.dp)
                .graphicsLayer { scaleX = settle.value; scaleY = settle.value }
                .size(BlankWidth, BlankHeight)
                .shadow(6.dp, BlankShape)
                .clip(BlankShape)
                .background(Ink.Track),
        ) {
            // What is done so far, from the bottom up.
            BoxWithConstraints(Modifier.align(Alignment.BottomCenter).fillMaxWidth().fillMaxHeight(filled.coerceAtLeast(0.03f)).background(ink)) {
                if (working) {
                    // The light that passes over it, from below the bottom edge to above the top.
                    val band = 22.dp
                    Box(
                        Modifier
                            .fillMaxWidth()
                            .height(band)
                            .offset(y = maxHeight - (maxHeight + band) * sweep)
                            .graphicsLayer { alpha = 0.28f }
                            .background(Color.White)
                    )
                }
            }
            Column(Modifier.fillMaxSize().padding(8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                // The grip, the label still to be printed and the contacts.
                Box(Modifier.width(32.dp).height(3.dp).clip(RoundedCornerShape(2.dp)).background(Ink.AccentEdge))
                Spacer(Modifier.height(6.dp))
                Box(Modifier.fillMaxWidth().weight(1f).clip(RoundedCornerShape(5.dp)).background(Color.White), contentAlignment = Alignment.Center) {
                    val cover = generation.cover
                    val picture: (@Composable () -> Unit)? = when {
                        generation.error != null -> null
                        port != null -> ({ Cover(port, Modifier.fillMaxSize(), textSize = 22.sp) })
                        cover != null -> ({
                            Image(
                                bitmap = remember(cover) { cover.asImageBitmap() },
                                contentDescription = null,
                                modifier = Modifier.fillMaxSize(),
                                contentScale = ContentScale.Crop,
                            )
                        })
                        else -> null
                    }
                    if (picture != null) {
                        // The cover fills too: pale and grey where the work has not got to, in
                        // its colours below that, with a bright line where the two meet.
                        Box(
                            Modifier.fillMaxSize()
                                .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                                .drawWithContent {
                                    drawContent()
                                    drawRect(Color.Gray, blendMode = BlendMode.Saturation)
                                    drawRect(Color.White, alpha = 0.55f)
                                }
                        ) { picture() }
                        Box(
                            Modifier.fillMaxSize().drawWithContent {
                                val top = size.height * (1f - filled)
                                clipRect(top = top) { this@drawWithContent.drawContent() }
                                if (working && filled < 1f) drawRect(
                                    Color.White,
                                    topLeft = Offset(0f, top - 1.dp.toPx()),
                                    size = Size(size.width, 2.dp.toPx()),
                                    alpha = 0.85f,
                                )
                            }
                        ) { picture() }
                    }
                    else Label(
                        when {
                            generation.error != null -> "!"
                            generation.finished -> "✓"
                            else -> "${(overall * 100).toInt()} %"
                        },
                        size = if (working) 16.sp else 26.sp,
                        weight = FontWeight.ExtraBold,
                        color = ink,
                    )
                }
                Spacer(Modifier.height(6.dp))
                Box(Modifier.fillMaxWidth().height(5.dp).clip(RoundedCornerShape(1.dp)).background(Ink.Line))
            }
        }
    }
}
