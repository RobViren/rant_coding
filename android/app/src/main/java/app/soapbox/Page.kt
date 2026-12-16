package app.soapbox

import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import android.content.ClipData
import android.os.Build
import android.widget.Toast
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch

/** One project: its current session's conversation, a talk button, and a typed turn box. */
@Composable
fun Page(core: Core, s: UiState, name: String) {
    val p = s.projects.find { it.name == name } ?: ProjectUi(name, false, 0, "Stopped", 0, 0)
    var draft by remember(name) { mutableStateOf(core.store.draft(name)) }
    val edit = { t: String -> draft = t; core.store.setDraft(name, t) }
    Column(Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxWidth().background(S1).padding(start = 6.dp, end = 6.dp, top = 6.dp, bottom = 12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.padding(start = 10.dp).weight(1f)) {
                    Text(name, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        StatusDot(p, s, 8.dp)
                        Text(subline(p, s, if (s.link != "online") "offline, " else ""), Modifier.padding(start = 6.dp), color = Muted, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
                Box {
                    var menu by remember { mutableStateOf(false) }
                    IconButton({ menu = true }) { Ic(R.drawable.ic_more_vert, "More", tint = Muted) }
                    ProjectMenu(core, s, p, menu, { menu = false }, null) { core.openPage(null) }
                }
            }
            TalkButton(core, s, p, Modifier.padding(start = 10.dp, end = 6.dp, top = 10.dp).fillMaxWidth(), compact = true)
        }
        HorizontalDivider(color = Line)
        Messages(core, s.chat, s.jump, Modifier.weight(1f).fillMaxWidth().clipToBounds())
        HorizontalDivider(color = Line)
        Row(Modifier.fillMaxWidth().background(S1).padding(start = 12.dp, end = 12.dp, top = 10.dp, bottom = 12.dp), verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val shape = RoundedCornerShape(14.dp)
            BasicTextField(
                draft, edit,
                Modifier.weight(1f).heightIn(min = 48.dp).clip(shape).background(Bg).border(1.dp, Line, shape).padding(horizontal = 14.dp, vertical = 13.dp),
                textStyle = TextStyle(color = Ink, fontFamily = Inter, fontSize = 15.sp), cursorBrush = SolidColor(Act), maxLines = 6,
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                decorationBox = { field -> Box { if (draft.isEmpty()) Text("Message", color = Dim, fontSize = 15.sp); field() } },
            )
            val ready = draft.isNotBlank()
            Box(
                Modifier.size(48.dp).clip(shape).background(if (ready) Act else S2).clickable(enabled = ready) {
                    core.sendText(name, draft.trim())
                    edit("")
                },
                contentAlignment = Alignment.Center,
            ) { Ic(R.drawable.ic_send, "Send", tint = if (ready) OnAct else Dim) }
        }
    }
}

@Composable
private fun Messages(core: Core, chat: ChatUi?, jump: Long, modifier: Modifier) {
    val lines = chat?.lines.orEmpty().asReversed()
    val list = rememberLazyListState()
    val nearTop by remember { derivedStateOf { list.layoutInfo.visibleItemsInfo.lastOrNull()?.let { it.index >= list.layoutInfo.totalItemsCount - 4 } ?: false } }
    LaunchedEffect(nearTop, lines.size) { if (nearTop) core.olderChat() }
    // The list keeps its place by key, so newer lines (or a first page replacing the Loading note) would land out of view.
    // The request runs before the next measure, while firstVisibleItemIndex still describes what was on screen.
    remember(lines.firstOrNull()?.at) { if (list.firstVisibleItemIndex <= 1) list.requestScrollToItem(0) }
    var jumped by rememberSaveable { mutableLongStateOf(0L) }
    LaunchedEffect(jump) {
        if (jump != jumped) {
            jumped = jump
            list.scrollToItem(0)
        }
    }
    val away by remember { derivedStateOf { list.firstVisibleItemIndex > 1 } }
    val scope = rememberCoroutineScope()
    Box(modifier) {
        // The server marks a compacted session as `<id>@<offset>`, with a marker line at that offset.
        val compactedAt = chat?.session?.substringAfterLast('@', "")?.toLongOrNull()
        LazyColumn(Modifier.fillMaxSize(), list, PaddingValues(horizontal = 16.dp, vertical = 14.dp), reverseLayout = true, verticalArrangement = Arrangement.spacedBy(12.dp)) {
            itemsIndexed(lines, key = { _, l -> l.at }) { i, l ->
                if (!l.user && l.at == compactedAt) {
                    CompactedMark()
                    return@itemsIndexed
                }
                val older = lines.getOrNull(i + 1)?.takeIf { it.user || it.at != compactedAt }
                Column {
                    if (older != null && l.user) Spacer(Modifier.height(12.dp))
                    if (older != null && !l.user && !older.user) HorizontalDivider(Modifier.padding(bottom = 12.dp).width(40.dp), color = Line)
                    LineView(l)
                }
            }
            val note = when {
                chat == null || chat.loading -> "Loading"
                lines.isEmpty() -> "Nothing in this session yet"
                else -> null
            }
            if (note != null) item("note") { Text(note, color = Dim, fontSize = 13.sp) }
        }
        AnimatedVisibility(away, Modifier.align(Alignment.BottomEnd).padding(12.dp), enter = fadeIn(), exit = fadeOut()) {
            val shape = RoundedCornerShape(12.dp)
            Box(
                Modifier.size(40.dp).clip(shape).background(S2).border(1.dp, Line, shape).clickable { scope.launch { list.animateScrollToItem(0) } },
                contentAlignment = Alignment.Center,
            ) { Ic(R.drawable.ic_arrow_downward, "Jump to latest") }
        }
    }
}

private val Bubble = RoundedCornerShape(16.dp, 16.dp, 4.dp, 16.dp)

@Composable
private fun CompactedMark() {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        HorizontalDivider(Modifier.weight(1f), color = Line)
        Text("Compacted", Modifier.padding(horizontal = 12.dp), color = Dim, fontSize = 13.sp)
        HorizontalDivider(Modifier.weight(1f), color = Line)
    }
}

@Composable
private fun LineView(l: ChatLine) {
    val clipboard = LocalClipboard.current
    val haptic = LocalHapticFeedback.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val copy = Modifier.pointerInput(l.text) {
        detectTapGestures(onLongPress = {
            haptic.performHapticFeedback(HapticFeedbackType.LongPress)
            scope.launch { clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("message", l.text))) }
            if (Build.VERSION.SDK_INT < 33) Toast.makeText(context, "Copied", Toast.LENGTH_SHORT).show()
        })
    }
    if (l.user) {
        Box(Modifier.fillMaxWidth().padding(start = 48.dp), contentAlignment = Alignment.CenterEnd) {
            Text(
                l.text,
                copy.clip(Bubble).background(S2).border(1.dp, Line, Bubble).padding(horizontal = 14.dp, vertical = 10.dp),
                color = Color(0xFFE6DED6), fontSize = 15.sp, lineHeight = 22.sp,
            )
        }
    } else Box(copy) { Markdown(l.text) }
}
