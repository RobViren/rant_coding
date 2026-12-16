package app.soapbox

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.exclude
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.delay
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.roundToInt

class MainViewModel(val core: Core) : ViewModel() {
    val state = core.state
}

class MainActivity : ComponentActivity() {
    private val core get() = (application as SoapboxApp).core

    private val perms = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { startService() }
    private val notifyPerm = registerForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        if (!ok) core.notice("Notifications are blocked, allow them for Soapbox in Android settings", error = true)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        handle(intent)
        perms.launch(arrayOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.POST_NOTIFICATIONS))
        setContent {
            val vm = viewModel { MainViewModel(core) }
            SoapboxTheme {
                Surface(Modifier.fillMaxSize(), color = Bg) { Screen(vm.core, vm.state.collectAsStateWithLifecycle().value, ::back, ::setNotify) }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    private fun handle(i: Intent?) {
        i?.dataString?.takeIf { it.startsWith("soapbox://pair") }?.let { if (core.pair(it)) core.notice("Paired, connecting") }
        i?.getStringExtra(Core.PAGE)?.let {
            i.removeExtra(Core.PAGE)
            core.openPage(it)
        }
    }

    private fun startService() {
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            startForegroundService(Intent(this, TalkService::class.java))
        }
    }

    private fun setNotify(on: Boolean) {
        core.setNotify(on)
        if (on && Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            notifyPerm.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    override fun onStart() {
        super.onStart()
        core.open()
        core.shown(true)
    }

    override fun onStop() {
        super.onStop()
        core.shown(false)
    }

    private fun back() {
        if (core.busy()) moveTaskToBack(true) else {
            stopService(Intent(this, TalkService::class.java))
            core.close()
            finishAndRemoveTask()
        }
    }
}

val Palette = listOf(0x7FB8AE, 0xE6B566, 0xE57373, 0x81A1E6, 0xB39DDB, 0xA5D6A7, 0xF48FB1, 0x90A4AE).map(Int::toLong)

fun rgb(c: Long) = Color(0xFF000000 or c)

val TAB_BAR = 56.dp

fun tokens(n: Long) = if (n >= 1000) "${n / 1000}k" else "$n"

private val clock = SimpleDateFormat("HH:mm", Locale.ROOT)

fun Modifier.press(onLong: (() -> Unit)? = null, onClick: () -> Unit) = combinedClickable(onLongClick = onLong, onClick = onClick)

@Composable
fun Screen(core: Core, s: UiState, back: () -> Unit, setNotify: (Boolean) -> Unit) {
    var settings by rememberSaveable { mutableStateOf(s.servers.isEmpty()) }
    var create by remember { mutableStateOf(false) }
    val tabs = rememberSaveableStateHolder()
    val page = s.page
    val tab = if (page == null) Tab.Projects else s.tab
    // The keyboard slides over the tab bar instead of unmounting it: content takes only the IME height beyond the tab bar.
    Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing.exclude(WindowInsets.ime))) {
        if (settings || tab == Tab.Projects) Column(Modifier.fillMaxWidth().background(S1)) {
            TopBar(core, s, settings, !settings, setNotify, { create = true }) { settings = !settings }
            HorizontalDivider(color = Line)
        }
        Box(Modifier.weight(1f).fillMaxWidth().consumeWindowInsets(PaddingValues(bottom = if (settings) 0.dp else TAB_BAR)).imePadding().clipToBounds()) {
            when {
                settings -> {
                    BackHandler { settings = false }
                    Settings(core, s)
                }
                page == null || tab == Tab.Projects -> tabs.SaveableStateProvider("projects") {
                    BackHandler(onBack = back)
                    Projects(core, s) { core.openPage(it, Tab.Files) }
                }
                tab == Tab.Chat -> tabs.SaveableStateProvider("chat/$page") {
                    BackHandler { core.showTab(Tab.Projects) }
                    Page(core, s, page)
                }
                else -> tabs.SaveableStateProvider("files/$page") { Browse(core, page) { core.showTab(Tab.Projects) } }
            }
            Notices(core, s, Modifier.align(Alignment.BottomCenter))
        }
        if (!settings) TabBar(tab, page != null, core::showTab)
    }
    if (create) NameDialog("New project", "", "Create", { create = false }) { core.create(it) }
}

/** Download progress and notices float over the bottom of the content so nothing shifts; tap a notice to dismiss it. */
@Composable
fun Notices(core: Core, s: UiState, modifier: Modifier) {
    Column(modifier.fillMaxWidth().padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        val shape = RoundedCornerShape(12.dp)
        val pill = Modifier.fillMaxWidth().clip(shape).background(S2).border(1.dp, Line, shape)
        s.download?.let { Text("Downloading $it", pill.padding(horizontal = 14.dp, vertical = 10.dp), color = Muted, fontSize = 13.sp) }
        s.notice?.let { Text(it, pill.clickable { core.notice(null) }.padding(horizontal = 14.dp, vertical = 10.dp), color = if (s.noticeError) Rec else Muted, fontSize = 14.sp) }
    }
}

@Composable
fun TopBar(core: Core, s: UiState, settings: Boolean, toggles: Boolean, setNotify: (Boolean) -> Unit, create: () -> Unit, toggle: () -> Unit) {
    Row(Modifier.fillMaxWidth().height(56.dp).padding(start = 16.dp, end = 6.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
            Ic(R.drawable.logo, null, tint = Act, size = 26.dp)
            Column(Modifier.padding(start = 8.dp)) {
                Text("Soapbox", fontWeight = FontWeight.Bold, fontSize = 17.sp, letterSpacing = 0.2.sp, maxLines = 1)
                if (s.link != "online") {
                    val error = s.servers.isNotEmpty() && s.link != "connecting"
                    Text(
                        when {
                            s.servers.isEmpty() -> "no server"
                            s.link == "connecting" -> "reconnecting"
                            else -> "server unreachable (${s.link})"
                        },
                        fontSize = 13.sp, lineHeight = 16.sp, color = if (error) Rec else Muted, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
        if (toggles) {
            s.speech?.let { Toggle("Speech", it, R.drawable.ic_volume_up, R.drawable.ic_volume_off, core::setSpeech) }
            Toggle("Autoplay", s.autoplay, R.drawable.ic_autoplay, R.drawable.ic_play_disabled, core::setAutoplay)
            Toggle("MFB", s.mfb, R.drawable.ic_headset_mic, R.drawable.ic_headset_off, core::setMfb)
            Toggle("Notify", s.notify, R.drawable.ic_notifications, R.drawable.ic_notifications_off, setNotify)
        }
        if (settings) IconButton(toggle) { Ic(R.drawable.ic_close, "Done", tint = Muted) }
        else Box {
            var menu by remember { mutableStateOf(false) }
            IconButton({ menu = true }) { Ic(R.drawable.ic_more_vert, "More", tint = Muted) }
            DropdownMenu(menu, { menu = false }) {
                DropdownMenuItem({ Text("New project") }, { menu = false; create() })
                DropdownMenuItem({ Text("Settings") }, { menu = false; toggle() })
            }
        }
    }
}

/** Slim icon tabs; the selected one sits on a quiet pill. Chat and Files stay disabled until a project is opened. */
@Composable
fun TabBar(tab: Tab, enabled: Boolean, show: (Tab) -> Unit) {
    Row(Modifier.fillMaxWidth().height(TAB_BAR).padding(horizontal = 24.dp, vertical = 4.dp)) {
        listOf(Tab.Projects to R.drawable.ic_view_agenda, Tab.Chat to R.drawable.ic_forum, Tab.Files to R.drawable.ic_folder_open).forEach { (t, icon) ->
            val on = t == tab
            val usable = t == Tab.Projects || enabled
            Box(
                Modifier.weight(1f).height(48.dp).selectable(on, null, null, usable, Role.Tab) { show(t) },
                contentAlignment = Alignment.Center,
            ) {
                Box(Modifier.size(64.dp, 32.dp).clip(CircleShape).background(if (on) S2 else Color.Transparent), contentAlignment = Alignment.Center) {
                    Ic(icon, t.name, tint = if (on) Ink else if (usable) Muted else Off)
                }
            }
        }
    }
}

/** A square mode toggle: orange tint when on, outlined and dim when off. */
@Composable
fun Toggle(label: String, on: Boolean, onIcon: Int, offIcon: Int, set: (Boolean) -> Unit) {
    val shape = RoundedCornerShape(12.dp)
    Box(
        Modifier.size(40.dp).clip(shape)
            .then(if (on) Modifier.background(ActSoft) else Modifier.border(1.dp, Line, shape))
            .toggleable(on, role = Role.Switch, onValueChange = set),
        contentAlignment = Alignment.Center,
    ) { Ic(if (on) onIcon else offIcon, label, tint = if (on) Act else Dim) }
}

@Composable
fun Projects(core: Core, s: UiState, browse: (String) -> Unit) {
    val (archived, live) = s.projects.partition { it.archived }
    val ids = s.groups.map { it.id }.toSet()
    val loose = live.filter { it.group !in ids }
    val unplayed = s.clips.filter { !it.played }.groupingBy { it.project }.eachCount()
    LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(8.dp), contentPadding = PaddingValues(start = 12.dp, end = 12.dp, top = 8.dp, bottom = 32.dp)) {
        items(loose, key = { "p${it.name}" }) { Tile(core, s, it, browse) }
        val section = { g: GroupUi, members: List<ProjectUi> ->
            item(key = "g${g.id}") { GroupHeader(core, s, g, members.size, members.sumOf { unplayed[it.name] ?: 0 }) }
            if (g.id !in s.collapsed) items(members, key = { "p${it.name}" }) { Box(Modifier.member(rgb(g.color))) { Tile(core, s, it, browse) } }
        }
        for (g in s.groups.sortedBy { it.name.lowercase() }) section(g, live.filter { it.group == g.id })
        if (archived.isNotEmpty()) section(GroupUi(ARCHIVE_GROUP, "Archived", 0x6E655E), archived)
    }
}

/** A group member: indented, with the group's color as a rail joining it to its header across the list spacing. */
private fun Modifier.member(color: Color) = drawBehind {
    val gap = 8.dp.toPx()
    drawRoundRect(color.copy(alpha = 0.33f), Offset(10.dp.toPx(), -gap), Size(3.dp.toPx(), size.height + gap), CornerRadius(2.dp.toPx()))
}.padding(start = 23.dp)

@Composable
fun GroupHeader(core: Core, s: UiState, g: GroupUi, count: Int, unplayed: Int) {
    var menu by remember { mutableStateOf(false) }
    var rename by remember { mutableStateOf(false) }
    var recolor by remember { mutableStateOf(false) }
    val open = g.id !in s.collapsed
    Box {
        Row(
            Modifier.padding(top = 8.dp).fillMaxWidth().clip(RoundedCornerShape(10.dp))
                .press(onLong = { if (g.id != ARCHIVE_GROUP) menu = true }) { core.toggleGroup(g.id) }.padding(start = 6.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.size(10.dp).clip(RoundedCornerShape(3.dp)).background(rgb(g.color)))
            Text(g.name.uppercase(), Modifier.padding(start = 10.dp).weight(1f), color = Muted, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, letterSpacing = 0.8.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (unplayed > 0) Badge(unplayed, small = true)
            Text("$count", Modifier.padding(start = 8.dp), color = Dim, fontSize = 13.sp, fontFamily = Mono)
            Ic(if (open) R.drawable.ic_expand_more else R.drawable.ic_chevron_right, if (open) "Collapse" else "Expand", Modifier.padding(start = 4.dp), tint = Dim, size = 20.dp)
        }
        DropdownMenu(menu, { menu = false }) {
            DropdownMenuItem({ Text("Rename") }, { menu = false; rename = true })
            DropdownMenuItem({ Text("Color") }, { menu = false; recolor = true })
            DropdownMenuItem({ Text("Delete group") }, { menu = false; core.deleteGroup(g.id) })
        }
    }
    if (rename) NameDialog("Rename group", g.name, "Save", { rename = false }) { core.saveGroup(g.id, it, g.color) }
    if (recolor) AlertDialog(
        onDismissRequest = { recolor = false },
        title = { Text("Color") },
        text = { Swatches(g.color) { core.saveGroup(g.id, g.name, it); recolor = false } },
        confirmButton = { TextButton({ recolor = false }) { Text("Cancel") } },
    )
}

@Composable
fun Swatches(current: Long, pick: (Long) -> Unit) {
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Palette.forEach { c ->
            Box(
                Modifier.size(28.dp).clip(CircleShape).background(rgb(c)).clickable { pick(c) },
                contentAlignment = Alignment.Center,
            ) { if (c == current) Ic(R.drawable.ic_check, "Selected", tint = Bg, size = 18.dp) }
        }
    }
}

@Composable
fun NameDialog(title: String, initial: String, action: String, dismiss: () -> Unit, done: (String) -> Unit) {
    var name by remember { mutableStateOf(initial) }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(title) },
        text = { OutlinedTextField(name, { name = it }, singleLine = true) },
        confirmButton = { TextButton({ if (name.isNotBlank()) done(name.trim()); dismiss() }) { Text(action) } },
        dismissButton = { TextButton(dismiss) { Text("Cancel", color = Muted) } },
    )
}

fun statusLine(p: ProjectUi, s: UiState): String {
    val extra = listOfNotNull(s.pending[p.name]?.let { "$it pending" }, s.orphans[p.name]?.let { if (p.name in s.failed) "failed turn, long press" else "unsent turn, long press" })
    return (listOf(status(p, s)) + extra).joinToString(", ")
}

private fun status(p: ProjectUi, s: UiState) = when {
    s.recording == p.name -> (if (s.live) "Recording" else "Calling") + if (s.link != "online") " offline, sends later" else ""
    p.archived -> "Archived"
    p.session == "Stopping" -> "Stopping after this turn"
    p.session == "Busy" -> "Working"
    p.session == "Idle" -> "Ready"
    else -> "Off"
}

/** Status words, then the context size in dim mono. */
fun subline(p: ProjectUi, s: UiState, prefix: String = "") = buildAnnotatedString {
    append(prefix + statusLine(p, s))
    if (p.context > 0) {
        append("   ")
        withStyle(SpanStyle(fontFamily = Mono, color = Dim)) { append("${tokens(p.context)} ctx") }
    }
}

@Composable
fun Tile(core: Core, s: UiState, p: ProjectUi, browse: (String) -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val selected = s.selected == p.name
    val clips = s.clips.filter { it.project == p.name }.sortedByDescending { it.id }
    val unplayed = clips.count { !it.played }
    val shape = RoundedCornerShape(16.dp)
    val off = p.archived || p.session == "Stopped"
    Box {
        Column(
            Modifier.fillMaxWidth().clip(shape).background(if (selected) Color(0xFF1F1914) else S1).border(1.dp, if (selected) Act else Line, shape)
                .press(onLong = { menu = true }) { core.select(p.name) }.padding(start = 14.dp, end = 10.dp, top = 12.dp, bottom = 12.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                StatusDot(p, s)
                Column(Modifier.weight(1f)) {
                    Text(p.name, color = if (off) Muted else Ink, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(subline(p, s), color = Muted, fontSize = 13.sp)
                }
                if (unplayed > 0) Badge(unplayed)
                if (p.session != "Stopped") SquareButton(R.drawable.ic_stop, "Stop", Muted, onLong = { core.stopSession(p.name) }) { core.notice("Hold to stop the ${p.name} session") }
                if (p.session == "Stopped" && !p.archived) SquareButton(R.drawable.ic_play_arrow, "Start", Ready) { core.startSession(p.name) }
            }
            if (selected && !p.archived) Expanded(core, s, p, clips)
        }
        ProjectMenu(core, s, p, menu, { menu = false }, browse)
    }
}

@Composable
fun SquareButton(icon: Int, desc: String, tint: Color, onLong: (() -> Unit)? = null, onClick: () -> Unit) {
    val shape = RoundedCornerShape(10.dp)
    Box(Modifier.size(36.dp).clip(shape).border(1.dp, Line, shape).press(onLong, onClick), contentAlignment = Alignment.Center) {
        Ic(icon, desc, tint = tint, size = 20.dp)
    }
}

/** A project's secondary actions; `browse` null leaves out browsing, `archived` runs after an archive. */
@Composable
fun ProjectMenu(core: Core, s: UiState, p: ProjectUi, open: Boolean, close: () -> Unit, browse: ((String) -> Unit)?, archived: () -> Unit = {}) {
    var moving by remember { mutableStateOf(false) }
    var confirm by remember { mutableStateOf<Triple<String, Color, () -> Unit>?>(null) }
    DropdownMenu(open, close) {
        val item = @Composable { label: String, f: () -> Unit -> DropdownMenuItem({ Text(label) }, { close(); f() }) }
        val risky = @Composable { label: String, color: Color, f: () -> Unit -> DropdownMenuItem({ Text(label, color = color) }, { close(); confirm = Triple(label, color, f) }) }
        if (s.orphans.containsKey(p.name)) {
            item("Send unsent turn") { core.sendOrphan(p.name) }
            item("Discard unsent turn") { core.discardOrphan(p.name) }
        }
        if (!p.archived) item("Move to group") { moving = true }
        if (!p.archived && browse != null) item("Browse files") { browse(p.name) }
        if (p.archived) item("Unarchive") { core.archive(p.name, false) }
        else risky("Archive", Color.Unspecified) {
            core.archive(p.name, true)
            archived()
        }
        if (p.session != "Stopped") {
            risky("Compact context", Color.Unspecified) { core.compactContext(p.name) }
            risky("Clear context", Rec) { core.clearContext(p.name) }
        }
    }
    if (moving) MoveDialog(core, s, p) { moving = false }
    confirm?.let { (label, color, f) ->
        AlertDialog(
            onDismissRequest = { confirm = null },
            title = { Text("$label ${p.name}?") },
            confirmButton = { TextButton({ confirm = null; f() }) { Text(label, color = color) } },
            dismissButton = { TextButton({ confirm = null }) { Text("Keep", color = Muted) } },
        )
    }
}

@Composable
fun Badge(n: Int, small: Boolean = false) {
    val h = if (small) 20.dp else 24.dp
    Box(
        Modifier.defaultMinSize(minWidth = h).height(h).clip(CircleShape).background(Act).padding(horizontal = if (small) 6.dp else 7.dp),
        contentAlignment = Alignment.Center,
    ) { Text("$n", color = OnAct, fontFamily = Mono, fontWeight = FontWeight.SemiBold, fontSize = if (small) 12.sp else 13.sp) }
}

@Composable
fun Expanded(core: Core, s: UiState, p: ProjectUi, clips: List<ClipUi>) {
    Row(Modifier.padding(top = 14.dp).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        TalkButton(core, s, p, Modifier.weight(1f))
        val shape = RoundedCornerShape(16.dp)
        Column(
            Modifier.width(84.dp).height(64.dp).clip(shape).background(S2).border(1.dp, Line, shape).clickable { core.openPage(p.name) },
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
        ) {
            Ic(R.drawable.ic_forum, null)
            Text("Chat", Modifier.padding(top = 2.dp), color = Muted, fontSize = 13.sp)
        }
    }
    if (clips.isEmpty()) return
    Row(Modifier.fillMaxWidth().padding(start = 2.dp, top = 14.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("Replies", Modifier.weight(1f), color = Muted, fontSize = 13.sp, fontWeight = FontWeight.Medium)
        Text("Clear all", Modifier.clip(RoundedCornerShape(6.dp)).clickable { core.clearClips(p.name) }.padding(horizontal = 4.dp, vertical = 4.dp), color = Dim, fontSize = 13.sp)
    }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        clips.forEach { ClipRow(core, it, s.playing == it.id) }
    }
}

@Composable
fun TalkButton(core: Core, s: UiState, p: ProjectUi, modifier: Modifier, compact: Boolean = false) {
    val mine = s.recording == p.name
    val other = s.recording != null && !mine
    var now by remember { mutableLongStateOf(SystemClock.elapsedRealtime()) }
    LaunchedEffect(mine) {
        while (mine) {
            now = SystemClock.elapsedRealtime()
            delay(1000)
        }
    }
    val secs = if (s.live) ((now - s.recordingSince) / 1000).coerceAtLeast(0) else 0
    val ink = if (other) Dim else OnAct
    Box(
        modifier.height(if (compact) 44.dp else 64.dp).clip(RoundedCornerShape(if (compact) 12.dp else 16.dp))
            .background(if (mine) Rec else if (other) S2 else Act)
            .press(onLong = { if (mine) core.endTurn(discard = true) }) { if (!other) core.talk(p.name) },
        contentAlignment = Alignment.Center,
    ) {
        if (mine) Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                buildAnnotatedString {
                    append("Send  ")
                    withStyle(SpanStyle(fontFamily = Mono)) { append("${secs / 60}:%02d".format(secs % 60)) }
                },
                color = ink, fontWeight = FontWeight.Bold, fontSize = if (compact) 16.sp else 20.sp,
            )
            if (!compact) Text(if (s.live) "hold to cancel" else "starting call, hold to cancel", color = ink, fontSize = 12.sp)
        } else Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Ic(R.drawable.ic_mic, null, tint = ink, size = if (compact) 22.dp else 28.dp)
            Text(
                if (other) (if (compact) "In use" else "Another project is recording") else "Talk",
                color = ink, fontWeight = if (other) FontWeight.Medium else FontWeight.Bold,
                fontSize = if (other) 14.sp else if (compact) 16.sp else 20.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
fun ClipRow(core: Core, c: ClipUi, playing: Boolean) {
    var progress by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(playing) {
        progress = 0f
        while (playing) {
            progress = core.player.progress
            delay(250)
        }
    }
    val shown by animateFloatAsState(progress, label = "progress")
    Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(if (playing) Color(0xFF2E241C) else S2)) {
        Row(Modifier.padding(start = 10.dp, end = 6.dp, top = 6.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            if (!c.played) Box(Modifier.size(6.dp).clip(CircleShape).background(Act))
            Text(clock.format(Date(c.at)), color = if (c.played) Muted else Ink, fontFamily = Mono, fontSize = 13.sp, fontWeight = if (c.played) null else FontWeight.SemiBold)
            Text(c.text, Modifier.weight(1f), color = Muted, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Box(
                Modifier.size(32.dp).clip(CircleShape).then(if (playing) Modifier.background(Act) else Modifier).clickable { core.play(c.id) },
                contentAlignment = Alignment.Center,
            ) { Ic(if (playing) R.drawable.ic_skip_next else R.drawable.ic_play_arrow, if (playing) "Skip" else "Play", tint = if (playing) OnAct else Ink) }
        }
        if (playing) Box(Modifier.align(Alignment.BottomStart).fillMaxWidth(shown.coerceIn(0f, 1f)).height(3.dp).background(Act))
    }
}

@Composable
fun MoveDialog(core: Core, s: UiState, p: ProjectUi, dismiss: () -> Unit) {
    var name by remember { mutableStateOf("") }
    var color by remember { mutableStateOf(Palette[s.groups.size % Palette.size]) }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text("Move ${p.name}") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                (listOf(GroupUi(0, "Ungrouped", 0x6E655E)) + s.groups.sortedBy { it.name.lowercase() }).forEach { g ->
                    Row(Modifier.fillMaxWidth().clickable { core.move(p.name, g.id); dismiss() }.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.size(12.dp).clip(RoundedCornerShape(3.dp)).background(rgb(g.color)))
                        Text(g.name, Modifier.padding(start = 10.dp), fontWeight = if (g.id == p.group) FontWeight.Bold else null)
                    }
                }
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(name, { name = it }, singleLine = true, label = { Text("New group") })
                Swatches(color) { color = it }
            }
        },
        confirmButton = {
            TextButton({
                if (name.isNotBlank()) {
                    val id = System.currentTimeMillis()
                    core.saveGroup(id, name.trim(), color)
                    core.move(p.name, id)
                }
                dismiss()
            }) { Text("Create and move") }
        },
        dismissButton = { TextButton(dismiss) { Text("Cancel", color = Muted) } },
    )
}

@Composable
fun Settings(core: Core, s: UiState) {
    var link by remember { mutableStateOf("") }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("SERVERS", color = Muted, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, letterSpacing = 0.8.sp)
        s.servers.forEachIndexed { i, srv ->
            val shape = RoundedCornerShape(16.dp)
            Row(Modifier.fillMaxWidth().clip(shape).background(S1).border(1.dp, if (i == s.current) Act else Line, shape).padding(end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                RadioButton(i == s.current, { core.selectServer(i) })
                Text(srv.name + if (srv.secret != null) " (pairing)" else "", Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                TextButton({ core.forget(i) }) { Text("Forget", color = Muted) }
            }
        }
        OutlinedTextField(link, { link = it }, Modifier.fillMaxWidth(), label = { Text("Paste soapbox://pair link") })
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
            Box(
                Modifier.height(44.dp).clip(RoundedCornerShape(12.dp)).background(if (link.isBlank()) S2 else Act)
                    .clickable(enabled = link.isNotBlank()) { if (core.pair(link)) link = "" }.padding(horizontal = 20.dp),
                contentAlignment = Alignment.Center,
            ) { Text("Pair", color = if (link.isBlank()) Dim else OnAct, fontWeight = FontWeight.SemiBold) }
        }
        Text("SOUNDS", Modifier.padding(top = 16.dp), color = Muted, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, letterSpacing = 0.8.sp)
        Text(
            "Previews play at media volume, or call volume during a turn. Start sounds use call volume, and most turn results do too. Other sounds use media volume outside a turn.",
            color = Dim, fontSize = 13.sp,
        )
        Cue.entries.forEach { c -> LevelRow(c, s.levels[c] ?: 0) { core.setLevel(c, it) } }
    }
}

/** Sets a cue's level when the slider is let go, which also plays it; the button plays it again. */
@Composable
fun LevelRow(c: Cue, level: Int, set: (Int) -> Unit) {
    var db by remember(level) { mutableFloatStateOf(level.toFloat()) }
    val shown = db.roundToInt()
    Column(Modifier.fillMaxWidth().padding(top = 8.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Column(Modifier.weight(1f)) {
                Text(c.label, fontSize = 16.sp, fontWeight = FontWeight.Medium)
                Text(c.about, color = Dim, fontSize = 13.sp)
            }
            Text((if (shown > 0) "+" else "") + "$shown dB", color = Muted, fontFamily = Mono, fontSize = 13.sp)
            SquareButton(R.drawable.ic_play_arrow, "Play ${c.label}", Ink) { set(shown) }
        }
        Slider(db, { db = it }, Modifier.fillMaxWidth().semantics { contentDescription = "${c.label} level" }, valueRange = Cues.LOW_DB.toFloat()..Cues.TOP_DB.toFloat(), onValueChangeFinished = { db = db.roundToInt().toFloat(); set(db.roundToInt()) })
    }
}
