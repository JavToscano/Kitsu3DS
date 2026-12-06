package org.kitsu3ds.app

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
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
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** How long the cartridge takes to go in: a game is not shown before that. */
const val INSERT_MILLIS = 950L

private val CardWidth = 132.dp
private val CardHeight = 150.dp

/**
 * A game being opened: its cartridge comes down from above and is pushed into a slot, and
 * stays there until the game is ready. Covers whatever is on screen.
 */
@Composable
fun Inserting(state: AppState) {
    val port = state.inserting ?: return
    // 0: out of sight above; 1: resting over the slot; 2: pushed in.
    val travel = remember(port.dir) { Animatable(0f) }
    val veil = remember(port.dir) { Animatable(0f) }
    LaunchedEffect(port.dir) {
        veil.animateTo(1f, tween(150))
        travel.animateTo(1f, tween(380, easing = LinearOutSlowInEasing))
        travel.animateTo(2f, tween(260, delayMillis = 60, easing = FastOutSlowInEasing))
        // The click at the end: a little way back out, and in again.
        travel.animateTo(1.9f, tween(60))
        travel.animateTo(2f, spring(dampingRatio = 0.45f, stiffness = 900f))
    }
    Box(
        Modifier.fillMaxSize().graphicsLayer { alpha = veil.value }.ground().pressable(RoundedCornerShape(0.dp)) {},
        contentAlignment = Alignment.Center,
    ) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(14.dp)) {
            // The cartridge goes behind the slot's front: what is below the slot's mouth hides it.
            Box(Modifier.width(CardWidth + 56.dp).height(CardHeight + 34.dp).clip(RoundedCornerShape(0.dp))) {
                val t = travel.value
                val above = -(CardHeight + 40.dp)
                val resting = 0.dp
                val pushed = CardHeight * 0.62f
                val y = if (t <= 1f) above + (resting - above) * t else resting + (pushed - resting) * (t - 1f)
                Cartridge(port, Modifier.align(Alignment.TopCenter).offset(y = y))
                Column(Modifier.align(Alignment.BottomCenter).fillMaxWidth()) {
                    Box(Modifier.fillMaxWidth().height(8.dp).clip(RoundedCornerShape(4.dp)).background(Ink.AccentEdge))
                    Box(Modifier.fillMaxWidth().height(26.dp).clip(RoundedCornerShape(bottomStart = 14.dp, bottomEnd = 14.dp)).background(Ink.Accent))
                }
            }
            Label(port.title, size = 16.sp, weight = FontWeight.SemiBold)
            Label("Abriendo…", size = 12.sp, color = Ink.Soft)
        }
    }
}

/** A cartridge with the game's cover as its label. */
@Composable
private fun Cartridge(port: Port, modifier: Modifier = Modifier) {
    Box(
        modifier
            .size(CardWidth, CardHeight)
            .shadow(6.dp, RoundedCornerShape(topStart = 10.dp, topEnd = 22.dp, bottomStart = 6.dp, bottomEnd = 6.dp))
            .clip(RoundedCornerShape(topStart = 10.dp, topEnd = 22.dp, bottomStart = 6.dp, bottomEnd = 6.dp))
            .background(Ink.Soft),
    ) {
        Column(Modifier.fillMaxSize().padding(10.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            // The grip along the top edge.
            Box(Modifier.width(44.dp).height(4.dp).clip(RoundedCornerShape(2.dp)).background(Ink.AccentEdge))
            Spacer(Modifier.height(8.dp))
            Cover(port, Modifier.fillMaxWidth().weight(1f), RoundedCornerShape(6.dp), 28.sp)
            Spacer(Modifier.height(8.dp))
            // The contacts along the bottom edge.
            Box(Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(1.dp)).background(Ink.Line))
        }
    }
}
