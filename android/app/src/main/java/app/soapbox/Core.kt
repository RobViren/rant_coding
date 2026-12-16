package app.soapbox

import android.app.Application
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ContentValues
import android.content.Intent
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build
import android.net.Uri
import android.os.SystemClock
import android.provider.MediaStore
import android.provider.Settings
import androidx.core.content.FileProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

data class ProjectUi(val name: String, val archived: Boolean, val activeMs: Long, val session: String, val context: Long, val group: Long)

data class GroupUi(val id: Long, val name: String, val color: Long)

data class ClipUi(val id: Long, val project: String, val text: String, val at: Long, val played: Boolean)

data class Entry(val name: String, val dir: Boolean, val size: Long)

class FileChunk(val total: Long, val data: ByteArray)

/** `at` is the record's byte offset in the session jsonl: unique within `session`, ordered by time. */
data class ChatLine(val at: Long, val user: Boolean, val text: String)

data class ChatUi(val project: String, val session: String? = null, val lines: List<ChatLine> = emptyList(), val more: Boolean = false, val loading: Boolean = true)

enum class Tab { Projects, Chat, Files }

data class UiState(
    val link: String = "offline",
    val servers: List<Server> = emptyList(),
    val current: Int = 0,
    val projects: List<ProjectUi> = emptyList(),
    val groups: List<GroupUi> = emptyList(),
    val selected: String? = null,
    val collapsed: Set<Long> = emptySet(),
    val recording: String? = null,
    val recordingSince: Long = 0,
    val live: Boolean = false,
    val pending: Map<String, Int> = emptyMap(),
    val orphans: Map<String, Long> = emptyMap(),
    val failed: Set<String> = emptySet(),
    val clips: List<ClipUi> = emptyList(),
    val playing: Long? = null,
    val queued: Int = 0,
    val autoplay: Boolean = true,
    /** Server wide reply speech; null until the server says (a server older than the setting never does). */
    val speech: Boolean? = null,
    val mfb: Boolean = true,
    val notify: Boolean = false,
    val levels: Map<Cue, Int> = emptyMap(),
    val notice: String? = null,
    val noticeError: Boolean = false,
    val download: String? = null,
    /** The current project, shown by the Chat and Files tabs: the one most recently opened. */
    val page: String? = null,
    val chat: ChatUi? = null,
    val tab: Tab = Tab.Projects,
    /** Bumped each time a chat is opened explicitly (tile, notification); the chat then lands on its newest line. */
    val jump: Long = 0,
)

fun msg(kind: String, vararg kv: Pair<String, Any?>): String =
    JSONObject().put(kind, JSONObject().apply { kv.forEach { put(it.first, it.second) } }).toString()

const val ARCHIVE_GROUP = -1L

/**
 * Process wide state and logic, built by the Application and driven by the foreground service. A turn lives in
 * files/turns/<id> as numbered pcm chunks plus project, rate, end (chunk count) and cancel markers until the server
 * gives a definitive outcome; acks, Missing and reconnects all resend from there. A failed turn loses its end marker
 * and gains a failed one, so it waits as an unsent turn for the user to resend or discard.
 */
class Core(private val ctx: Application) {
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    val store = Store(ctx)
    private val cache = Cache(File(ctx.cacheDir, "views"), scope)
    val state = MutableStateFlow(UiState(autoplay = store.autoplay, mfb = store.mfb, notify = store.notify, levels = Cue.entries.associateWith(store::level), selected = store.lastProject, collapsed = store.collapsed, page = store.page, chat = store.page?.let(::cachedChat)))
    val link = Link(this)
    private val clips = Clips(File(ctx.filesDir, "replies"))
    val player = Player(clips, ::refreshClips)
    private val call = Call(ctx, scope)
    private val am = ctx.getSystemService(AudioManager::class.java)
    private val nm = ctx.getSystemService(NotificationManager::class.java)
    private val turnsDir = File(ctx.filesDir, "turns").apply { mkdirs() }
    private val acked = ConcurrentHashMap<Long, MutableSet<Int>>()
    /** Projects whose latest turn was typed: their turns and replies stay silent. */
    private val typedLast = ConcurrentHashMap.newKeySet<String>()
    private val waiting = ConcurrentHashMap<String, CompletableFuture<Any>>()
    /** Projects whose session finished a reply; their notification alerts once an unplayed clip exists. */
    private val due = ConcurrentHashMap.newKeySet<String>()
    /** Unplayed count shown by each posted reply notification. */
    private val noted = HashMap<String, Int>()
    @Volatile private var visible = false
    /** Servers (by key) that dropped the link after a Speech query instead of answering: too old to ask again. */
    private val speechless = ConcurrentHashMap.newKeySet<String>()
    @Volatile private var speechAsked: String? = null
    private var rec: Recorder? = null
    private var recTurn = 0L
    /** The current turn already rebuilt its route once after a dead microphone. */
    private var rebuilt = false
    private var endedAt = 0L

    init {
        Logx.init(ctx.filesDir)
        Cues.init(ctx, store::level)
        Logx.line("app.start", "key" to Proto.publicKey(store.privateKey).take(8))
        nm.createNotificationChannel(NotificationChannel("replies", "Replies", NotificationManager.IMPORTANCE_DEFAULT))
        refreshServers()
        refreshTurns()
        refreshClips()
        link.connect(store.server())
        scope.launch {
            while (true) {
                delay(10000)
                if (link.up) Logx.take().takeIf { it.isNotEmpty() }?.let { send(msg("Log", "lines" to JSONArray(it))) }
            }
        }
    }

    private fun send(json: String, blob: ByteArray? = null) = link.send(json, blob)

    fun setLink(s: String) {
        if (s == "offline") speechAsked?.let { speechless.add(it); speechAsked = null }
        state.update { it.copy(link = s) }
    }

    private var noticeTimer: Job? = null
    /** Project whose permission prompt the sticky notice reports; it clears once that session moves on. */
    private var permissionFor: String? = null

    /** Shows `s` for a few seconds; a sticky one stays until replaced, tapped, or cleared by what it reports on. */
    fun notice(s: String?, sticky: Boolean = false, error: Boolean = false) {
        noticeTimer?.cancel()
        permissionFor = null
        state.update { it.copy(notice = s, noticeError = error) }
        if (s != null && !sticky) noticeTimer = scope.launch {
            delay(NOTICE_MS)
            state.update { if (it.notice == s) it.copy(notice = null) else it }
        }
    }

    private fun refreshServers() = state.update { it.copy(servers = store.servers, current = store.current) }

    fun onUp(s: Server) {
        Logx.line("link.up", "server" to s.name, "pairing" to (s.secret != null))
        if (s.secret != null) {
            store.servers = store.servers.map { if (it.key == s.key) it.copy(secret = null) else it }
            refreshServers()
        }
        notice(null)
        setLink("online")
    }

    fun onMessage(json: String, blob: ByteArray?) {
        if (json.startsWith("\"")) return
        val o = JSONObject(json)
        val kind = o.keys().next()
        val m = o.getJSONObject(kind)
        when (kind) {
            "Snapshot" -> {
                val ps = m.getJSONArray("projects").let { a -> (0 until a.length()).map { project(a.getJSONObject(it)) } }
                val gs = m.optJSONArray("groups")?.let(::groups).orEmpty()
                settled(state.value.projects, ps)
                state.update { it.copy(projects = ps.sortedByDescending(ProjectUi::activeMs), groups = gs) }
                if (store.replyHigh == 0L) {
                    val rs = m.getJSONArray("replies")
                    store.replyHigh = (0 until rs.length()).maxOfOrNull { rs.getJSONObject(it).getLong("reply") } ?: 1
                }
                send(msg("ReplaySince", "after" to store.replyHigh))
                store.server()?.key?.takeIf { it !in speechless }?.let { key ->
                    speechAsked = key
                    send(msg("Speech", "on" to JSONObject.NULL))
                }
                state.value.page?.let(::history)
                resume()
            }
            "Project" -> {
                val p = project(m)
                val was = state.value.projects.find { it.name == p.name }
                if (p.name == permissionFor && (was?.session != p.session || was.context != p.context)) notice(null)
                settled(state.value.projects, listOf(p))
                state.update { s -> s.copy(projects = (s.projects.filter { it.name != p.name } + p).sortedByDescending(ProjectUi::activeMs)) }
            }
            "ChunkAck" -> acked.getOrPut(m.getLong("turn")) { ConcurrentHashMap.newKeySet() }.add(m.getInt("index"))
            "Missing" -> {
                val turn = m.getLong("turn")
                val ix = m.getJSONArray("indices")
                Logx.line("turn.missing", "id" to turn, "n" to ix.length())
                for (i in 0 until ix.length()) sendChunk(turn, ix.getInt(i))
                sendEnd(turn)
            }
            "Turn" -> outcome(m.getLong("turn"), m.get("outcome"))
            "ReplyAudio" -> {
                val c = clips.chunk(m.getLong("reply"), m.getString("project"), m.getInt("index"), m.getString("text"), m.getInt("rate"), blob ?: ByteArray(0))
                if (c != null) {
                    val mine = c.project == (state.value.selected ?: store.lastProject)
                    if (state.value.autoplay && mine) player.enqueue(c.id) else refreshClips()
                    // With notifications on, the notification is the alert; a cue too would double it.
                    if (!state.value.notify && (rec != null || !mine) && c.project !in typedLast) Cues.play(Cue.Reply)
                }
            }
            "ReplyDone" -> {
                val id = m.getLong("reply")
                clips.done(id)
                refreshClips()
                if (id > store.replyHigh) store.replyHigh = id
            }
            "NeedsPermission" -> {
                Cues.play(Cue.Permission)
                val p = m.getString("project")
                notice("$p is waiting for a permission prompt", sticky = true)
                permissionFor = p
            }
            "Entries" -> {
                val key = listKey(m.getString("project"), m.getString("path"))
                val a = m.getJSONArray("entries")
                cache.put(viewKey(key), a.toString())
                waiting.remove(key)?.complete(entries(a))
            }
            "FileData" -> waiting.remove(readKey(m.getString("project"), m.getString("path"), m.getLong("offset")))
                ?.complete(FileChunk(m.getLong("total"), blob ?: ByteArray(0)))
            "History" -> chat(m.getString("project"), m.getString("session"), lines(m.getJSONArray("messages")), m.getLong("before") == NEWEST, m.getBoolean("more"))
            "Chat" -> chat(m.getString("project"), m.getString("session"), lines(JSONArray().put(m.getJSONObject("message"))), live = true)
            "Speech" -> {
                speechAsked = null
                state.update { it.copy(speech = m.getBoolean("on")) }
            }
            "Error" -> {
                val text = m.getString("message")
                Logx.line("server.error", "msg" to text.replace(' ', '_'))
                if (waiting.isEmpty()) notice(text, error = true)
                waiting.keys.toList().forEach { k -> waiting.remove(k)?.completeExceptionally(RuntimeException(text)) }
            }
        }
    }

    private fun lines(a: JSONArray) = (0 until a.length()).map { a.getJSONObject(it) }.map { ChatLine(it.getLong("at"), it.getBoolean("user"), it.getString("text")) }

    private fun entries(a: JSONArray) = (0 until a.length()).map { a.getJSONObject(it) }.map { Entry(it.getString("name"), it.getBoolean("dir"), it.getLong("size")) }

    /** Cache keys carry the server key: two servers can have projects of the same name. */
    private fun viewKey(k: String) = "${store.server()?.key}\u0000$k"

    /** The last known transcript, still marked loading until the server's newest page arrives. */
    private fun cachedChat(project: String): ChatUi = cache.get(viewKey("C$project"))?.let {
        runCatching { JSONObject(it).let { o -> ChatUi(project, o.getString("session"), lines(o.getJSONArray("lines")), o.getBoolean("more")) } }.getOrNull()
    } ?: ChatUi(project)

    private fun saveChat(c: ChatUi) {
        val session = c.session ?: return
        val kept = c.lines.takeLast(CACHED_LINES)
        val a = JSONArray(kept.map { JSONObject().put("at", it.at).put("user", it.user).put("text", it.text) })
        cache.put(viewKey("C${c.project}"), JSONObject().put("session", session).put("more", c.more || kept.size < c.lines.size).put("lines", a).toString())
    }

    fun cachedList(project: String, path: String): List<Entry>? =
        cache.get(viewKey(listKey(project, path)))?.let { runCatching { entries(JSONArray(it)) }.getOrNull() }

    /** Merges a page or a live line into the open chat. A new session (after a /clear) or a gap starts over. */
    private fun chat(project: String, session: String, got: List<ChatLine>, newest: Boolean = false, more: Boolean = false, live: Boolean = false) {
        val c = state.value.chat?.takeIf { it.project == project } ?: return
        if (c.session != session && live) {
            history(project)
            return
        }
        val fresh = c.session != session || (newest && more && got.isNotEmpty() && got.first().at > (c.lines.lastOrNull()?.at ?: -1))
        val lines = ((if (fresh) emptyList() else c.lines) + got).associateBy { it.at }.values.sortedBy { it.at }
        val keepMore = live || (newest && !fresh)
        val next = c.copy(session = session, lines = lines, more = if (keepMore) c.more else more, loading = if (live) c.loading else false)
        state.update { it.copy(chat = next) }
        saveChat(next)
    }

    private fun history(project: String, before: Long = NEWEST) = send(msg("History", "project" to project, "before" to before))

    fun select(project: String) {
        store.lastProject = project
        state.update { it.copy(selected = project) }
    }

    /** Makes `project` current and shows `tab`; null clears the current project and goes back to the list. */
    fun openPage(project: String?, tab: Tab = Tab.Chat) {
        store.page = project
        if (project != null) store.lastProject = project
        val same = project != null && state.value.chat?.project == project
        val chat = if (same) state.value.chat else project?.let(::cachedChat)
        state.update { it.copy(page = project, selected = project ?: it.selected, chat = chat, tab = if (project == null) Tab.Projects else tab, jump = it.jump + if (tab == Tab.Chat) 1 else 0) }
        if (!same) project?.let(::history)
        if (tab == Tab.Chat) project?.let(::seen)
        refreshClips()
    }

    fun showTab(tab: Tab) {
        val page = state.value.page ?: return
        state.update { it.copy(tab = tab) }
        if (tab == Tab.Chat) seen(page)
        refreshClips()
    }

    fun shown(v: Boolean) {
        visible = v
        refreshClips()
    }

    fun olderChat() {
        val c = state.value.chat ?: return
        if (!c.more || c.loading || c.lines.isEmpty()) return
        state.update { it.copy(chat = c.copy(loading = true)) }
        if (!history(c.project, c.lines.first().at)) state.update { it.copy(chat = c) }
    }

    /** Staged like a spoken turn (project, text, end) so it survives restarts and resends until it has an outcome. */
    fun sendText(project: String, text: String) {
        val id = System.currentTimeMillis()
        val d = dir(id).apply { mkdirs() }
        File(d, "project").writeText(project)
        File(d, "text").writeText(text)
        File(d, "end").writeText("0")
        typedLast.add(project)
        Logx.line("turn.text", "id" to id, "project" to project, "chars" to text.length)
        sendEnd(id)
    }

    private fun project(o: JSONObject) =
        ProjectUi(o.getString("name"), o.getBoolean("archived"), o.getLong("active_ms"), o.getString("session"), o.optLong("context"), o.optLong("group"))

    /** A session that was working and went quiet has finished its reply. */
    private fun settled(before: List<ProjectUi>, after: List<ProjectUi>) {
        if (!state.value.notify) return
        val was = before.associate { it.name to it.session }
        for (p in after) {
            val w = was[p.name]
            if ((w == "Busy" && p.session == "Idle") || (w == "Stopping" && p.session == "Stopped")) due.add(p.name)
        }
        notes()
    }

    /**
     * One notification per project showing its unplayed clip count (the tile badge). It alerts when a reply settles,
     * updates silently as the count changes, and goes away once the project's reply plays or its page is opened.
     */
    @Synchronized
    private fun notes() {
        val s = state.value
        val unplayed = s.clips.filter { !it.played }.groupingBy { it.project }.eachCount()
        val playing = s.clips.find { it.id == s.playing }?.project
        val active = nm.activeNotifications.filter { it.id == REPLY_NOTE }.mapNotNull { it.tag }.toSet()
        for (p in due + noted.keys) {
            val n = unplayed[p] ?: 0
            val seen = !s.notify || p == playing || (visible && s.tab == Tab.Chat && s.page == p)
            if (seen) due.remove(p)
            when {
                seen || n == 0 -> if (noted.remove(p) != null) nm.cancel(p, REPLY_NOTE)
                due.remove(p) -> post(p, n, alert = true)
                p !in active -> noted.remove(p)
                noted[p] != n -> post(p, n, alert = false)
            }
        }
    }

    @Synchronized
    private fun seen(project: String) {
        due.remove(project)
        noted.remove(project)
        nm.cancel(project, REPLY_NOTE)
    }

    private fun post(project: String, n: Int, alert: Boolean) {
        noted[project] = n
        val i = Intent(ctx, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).putExtra(PAGE, project)
        val open = PendingIntent.getActivity(ctx, project.hashCode(), i, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        nm.notify(project, REPLY_NOTE, Notification.Builder(ctx, "replies")
            .setSmallIcon(android.R.drawable.ic_btn_speak_now)
            .setContentTitle(project)
            .setContentText(if (n == 1) "1 new reply" else "$n new replies")
            .setNumber(n)
            .setOnlyAlertOnce(!alert)
            .setAutoCancel(true)
            .setContentIntent(open)
            .build())
    }

    private fun groups(a: JSONArray) = (0 until a.length()).map { a.getJSONObject(it) }.map { GroupUi(it.getLong("id"), it.getString("name"), it.getLong("color")) }

    /** A visible Chat tab counts as heard: its project's clips stop counting as unplayed, new ones included. */
    private fun refreshClips() {
        state.value.takeIf { visible && it.tab == Tab.Chat }?.page?.let { p -> clips.all().filter { it.project == p && !it.played }.forEach(clips::played) }
        state.update { s -> s.copy(clips = clips.all().map { ClipUi(it.id, it.project, it.text, it.at, it.played) }, playing = player.current, queued = player.queued) }
        notes()
    }

    fun talk(project: String) {
        if (state.value.recording != null) endTurn() else startTurn(project)
    }

    fun mfb() {
        Logx.line("mfb", "recording" to (rec != null), "on" to state.value.mfb)
        if (!state.value.mfb) return
        if (rec != null) return endTurn()
        if (SystemClock.elapsedRealtime() - endedAt < 800) return
        val p = state.value.selected ?: store.lastProject
        if (p == null) Cues.play(Cue.Error) else startTurn(p)
    }

    @Synchronized
    fun startTurn(project: String) {
        if (rec != null) return
        store.lastProject = project
        typedLast.remove(project)
        val id = System.currentTimeMillis()
        player.interrupt()
        val dir = File(turnsDir, "$id").apply { mkdirs() }
        File(dir, "project").writeText(project)
        player.paused = true
        val r = Recorder(dir, am, onChunk = { sendChunk(id, it) }, onEnd = { sendEnd(id) }, onProbe = { dead, silent, maxDb -> probed(id, dead, silent, maxDb) })
        try {
            r.start()
        } catch (e: Exception) {
            Logx.line("rec.err", "err" to e.message?.replace(' ', '_'))
            dir.deleteRecursively()
            player.paused = false
            Cues.play(Cue.Error)
            notice("Recording failed: ${e.message}", error = true)
            return
        }
        rec = r
        recTurn = id
        rebuilt = false
        state.update { it.copy(recording = project, recordingSince = SystemClock.elapsedRealtime(), live = false) }
        Logx.line("turn.start", "id" to id, "project" to project)
        Cues.route = Cues.Route.Changing
        call.begin(id, onReady = { ready(id, it) }, onHangup = { hungUp(id) })
    }

    @Synchronized
    private fun ready(id: Long, ok: Boolean) {
        val r = rec?.takeIf { recTurn == id } ?: return
        if (!ok) {
            endTurn(discard = true, failed = true)
            notice(if (rebuilt) "Headset audio did not reconnect, the turn was dropped" else "Headset audio never connected, nothing was recorded", error = true)
            return
        }
        r.reopen()
        Cues.route = Cues.Route.Call
        if (link.up) Cues.play(Cue.Start) else {
            Cues.play(Cue.Offline)
            notice("Server unreachable, this turn will be sent when it is back", sticky = true, error = true)
        }
        state.update { if (rebuilt) it.copy(live = true) else it.copy(live = true, recordingSince = SystemClock.elapsedRealtime()) }
        r.probe()
    }

    /**
     * The route sometimes comes up delivering digital silence (seen right after the previous turn's route went back).
     * The first time, signal it at once, tear down the call and recorder, and bring both back up within the same
     * turn; a second dead route ends the turn.
     */
    @Synchronized
    private fun probed(id: Long, dead: Boolean, silent: Int, maxDb: Int) {
        val r = rec?.takeIf { recTurn == id } ?: return
        if (!dead) {
            if (rebuilt) Logx.line("rec.revived", "id" to id, "silent" to silent, "max_db" to maxDb)
            return
        }
        Logx.line("rec.dead", "id" to id, "silent" to silent, "of" to Recorder.PROBE_FRAMES, "max_db" to maxDb, "retry" to rebuilt)
        if (rebuilt) {
            endTurn(discard = true, failed = true)
            notice("The microphone stayed silent after reconnecting, the turn was dropped", error = true)
            return
        }
        rebuilt = true
        r.close()
        Cues.play(Cue.Error)
        notice("Microphone was silent, reconnecting it. Wait for the start cue", error = true)
        state.update { it.copy(live = false) }
        scope.launch {
            withTimeoutOrNull(3000) { while (Cues.busy) delay(20) }
            synchronized(this@Core) {
                if (rec !== r) return@launch
                Cues.route = Cues.Route.Changing
                call.end(id)
            }
            routeDown()
            delay(500)
            synchronized(this@Core) {
                if (rec !== r) return@launch
                call.begin(id, onReady = { ready(id, it) }, onHangup = { hungUp(id) })
            }
        }
    }

    @Synchronized
    private fun hungUp(id: Long) {
        if (recTurn == id) Cues.route = Cues.Route.Changing
        if (state.value.mfb) endTurn(only = id)
    }

    @Synchronized
    fun endTurn(discard: Boolean = false, only: Long? = null, failed: Boolean = false) {
        val r = rec ?: return
        val id = recTurn
        if (only != null && only != id) return
        rec = null
        endedAt = SystemClock.elapsedRealtime()
        r.end(discard)
        // A streamed turn usually lands within half a second, so its landed cue is the only one needed. The stop
        // cue is for when that confirmation is slow, so pressing the button never meets silence.
        val slow = if (discard) null else scope.launch {
            if (withTimeoutOrNull(1200) { while (!settled(id)) delay(20) } == null) Cues.play(Cue.Stop)
        }
        if (failed) Cues.play(Cue.Error) else if (discard) Cues.play(Cue.Stop)
        scope.launch {
            // Holding the call until this turn's cue is out keeps it at the start cue's volume and clear of the route
            // change. Without a live call (never connected, or hung up from the headset) cues wait for media.
            if (Cues.route == Cues.Route.Call) {
                slow?.join()
                withTimeoutOrNull(3000) { while (Cues.busy && Cues.route == Cues.Route.Call) delay(20) }
            } else delay(350)
            if (!leaveCall(id)) return@launch
            mediaRouteBack()
            resumePlayback(id)
        }
        state.update { it.copy(recording = null, live = false) }
        Logx.line("turn.stop", "id" to id, "discard" to discard, "hangup" to (only != null))
        if (discard) scope.launch(Dispatchers.IO) {
            r.join()
            cancel(id)
        }
    }

    private fun settled(turn: Long) = dir(turn).let { !it.exists() || File(it, "failed").exists() }

    /** False when a newer turn has taken over the route; starting it already ended this turn's call. */
    @Synchronized
    private fun leaveCall(turn: Long): Boolean {
        if (rec != null || recTurn != turn) return false
        Cues.route = Cues.Route.Changing
        call.end(turn)
        return true
    }

    /**
     * Media written while the call's audio mode and SCO link are tearing down is lost, and a Bluetooth headset takes
     * a second or more after that to restart its media (A2DP) stream, so replies wait for both.
     */
    private suspend fun mediaRouteBack() {
        val t0 = SystemClock.elapsedRealtime()
        routeDown()
        val bt = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS).any { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_A2DP }
        delay(if (bt) 1500 else 300)
        Logx.line("route.back", "ms" to SystemClock.elapsedRealtime() - t0, "bt" to bt)
    }

    private suspend fun routeDown() = withTimeoutOrNull(3000) {
        while (am.mode != AudioManager.MODE_NORMAL || (Build.VERSION.SDK_INT >= 31 && am.communicationDevice?.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO)) delay(50)
    }

    @Synchronized
    private fun resumePlayback(turn: Long) {
        if (rec != null || recTurn != turn) return
        Cues.route = Cues.Route.Media
        player.paused = false
    }

    private fun dir(turn: Long) = File(turnsDir, "$turn")

    private fun sendChunk(turn: Long, i: Int) {
        val d = dir(turn)
        val f = File(d, "%06d.pcm".format(i))
        val rate = runCatching { File(d, "rate").readText().toInt() }.getOrNull() ?: return
        if (!f.exists()) return
        send(msg("TurnChunk", "turn" to turn, "project" to File(d, "project").readText(), "index" to i, "rate" to rate), f.readBytes())
    }

    private fun sendEnd(turn: Long) {
        val d = dir(turn)
        val n = runCatching { File(d, "end").readText().toInt() }.getOrNull() ?: return
        val project = File(d, "project").readText()
        val text = File(d, "text").takeIf { it.exists() }?.readText()
        send(if (text != null) msg("TurnText", "turn" to turn, "project" to project, "text" to text) else msg("TurnEnd", "turn" to turn, "project" to project, "chunks" to n))
        refreshTurns()
    }

    private fun cancel(turn: Long) {
        val d = dir(turn)
        if (!d.exists()) return
        File(d, "cancel").createNewFile()
        send(msg("CancelTurn", "turn" to turn, "project" to File(d, "project").readText()))
        refreshTurns()
    }

    private fun outcome(turn: Long, o: Any) {
        val d = dir(turn)
        if (!d.exists()) return
        val kind = if (o is JSONObject) o.keys().next() else o.toString()
        val typed = File(d, "text").exists()
        Logx.line("turn.outcome", "id" to turn, "outcome" to kind, "typed" to typed)
        when (kind) {
            "Landed" -> {
                if (!typed) Cues.play(Cue.Landed)
                if (state.value.notice?.startsWith("Turn failed") == true) notice(null)
            }
            "Misfire" -> if (!typed) Cues.play(Cue.Misfire)
            "Error" -> {
                if (!typed) Cues.play(Cue.Error)
                notice("Turn failed: ${(o as JSONObject).optString("Error")}. Long press the project to resend or discard it", error = true)
                File(d, "end").delete()
                File(d, "failed").createNewFile()
                acked.remove(turn)
                refreshTurns()
                return
            }
        }
        d.deleteRecursively()
        acked.remove(turn)
        refreshTurns()
    }

    /** After a (re)connect: finish what each staged turn still needs. Unfinished turns not being recorded wait for the user. */
    @Synchronized
    private fun resume() {
        for (d in turnsDir.listFiles().orEmpty()) {
            val id = d.name.toLongOrNull() ?: continue
            when {
                rec != null && id == recTurn -> {
                    val got = acked[id].orEmpty()
                    d.listFiles().orEmpty().mapNotNull { it.name.removeSuffix(".pcm").takeIf { n -> n != it.name }?.toIntOrNull() }
                        .filter { it !in got }.sorted().forEach { sendChunk(id, it) }
                }
                File(d, "cancel").exists() -> cancel(id)
                File(d, "end").exists() -> sendEnd(id)
            }
        }
        refreshTurns()
    }

    @Synchronized
    fun refreshTurns() {
        val dirs = turnsDir.listFiles().orEmpty().filter { (it.name.toLongOrNull() ?: 0L) != (if (rec != null) recTurn else -1L) }
        val proj = { d: File -> runCatching { File(d, "project").readText() }.getOrDefault("?") }
        val pending = dirs.groupingBy(proj).eachCount()
        val orphans = dirs.filter { !File(it, "end").exists() && !File(it, "cancel").exists() }.associate { proj(it) to it.name.toLong() }
        val failed = dirs.filter { File(it, "failed").exists() }.map(proj).toSet()
        state.update { it.copy(pending = pending, orphans = orphans, failed = failed) }
    }

    fun sendOrphan(project: String) {
        val id = state.value.orphans[project] ?: return
        val d = dir(id)
        val n = d.listFiles().orEmpty().mapNotNull { it.name.removeSuffix(".pcm").takeIf { s -> s != it.name }?.toIntOrNull() }.maxOrNull()?.plus(1) ?: 0
        val typed = File(d, "text").exists()
        File(d, "end").writeText("$n")
        File(d, "failed").delete()
        if (!typed && (!File(d, "rate").exists() || n == 0)) d.deleteRecursively().also { refreshTurns() } else resume()
    }

    fun discardOrphan(project: String) = state.value.orphans[project]?.let { cancel(it) }

    fun startSession(p: String) = send(msg("StartSession", "project" to p))

    fun stopSession(p: String) {
        if (state.value.recording == p) endTurn(discard = true)
        send(msg("StopSession", "project" to p))
    }

    fun clearContext(p: String) = send(msg("ClearContext", "project" to p))
    fun compactContext(p: String) = send(msg("CompactContext", "project" to p))
    fun archive(p: String, archived: Boolean) = send(msg("ArchiveProject", "name" to p, "archived" to archived))
    fun create(p: String) = send(msg("CreateProject", "name" to p))
    fun move(p: String, group: Long) = send(msg("MoveProject", "project" to p, "group" to group))
    fun deleteGroup(id: Long) = send(msg("DeleteGroup", "id" to id))

    fun saveGroup(id: Long, name: String, color: Long) =
        send(msg("SaveGroup", "group" to JSONObject().put("id", id).put("name", name).put("color", color)))

    fun toggleGroup(id: Long) {
        val c = state.value.collapsed.let { if (id in it) it - id else it + id }
        store.collapsed = c
        state.update { it.copy(collapsed = c) }
    }

    fun play(id: Long) = player.play(id)

    fun clearClips(project: String) {
        player.drop(clips.remove(project))
        refreshClips()
    }

    fun setAutoplay(on: Boolean) {
        store.autoplay = on
        state.update { it.copy(autoplay = on) }
    }

    fun setSpeech(on: Boolean) {
        if (send(msg("Speech", "on" to on))) state.update { it.copy(speech = on) } else notice("Server unreachable", error = true)
    }

    fun setMfb(on: Boolean) {
        store.mfb = on
        state.update { it.copy(mfb = on) }
    }

    /** Applies the level and plays the cue so it can be judged. */
    fun setLevel(c: Cue, db: Int) {
        store.setLevel(c, db)
        state.update { it.copy(levels = it.levels + (c to db)) }
        Cues.play(c)
    }

    fun setNotify(on: Boolean) {
        store.notify = on
        state.update { it.copy(notify = on) }
        notes()
    }

    private fun listKey(project: String, path: String) = "L$project\u0000$path"
    private fun readKey(project: String, path: String, offset: Long) = "R$project\u0000$path\u0000$offset"

    /** Blocking request and reply over the link; call off the main thread. Retries across reconnects. */
    @Suppress("UNCHECKED_CAST")
    private fun <T> ask(key: String, json: String): T {
        repeat(4) {
            val f = waiting.computeIfAbsent(key) { CompletableFuture() }
            if (!send(json)) {
                Thread.sleep(2000)
                return@repeat
            }
            try {
                return f.get(20, TimeUnit.SECONDS) as T
            } catch (e: TimeoutException) {
                Logx.line("ask.timeout", "key" to key.take(1))
            } catch (e: ExecutionException) {
                throw e.cause ?: e
            }
        }
        waiting.remove(key)
        error("server did not answer")
    }

    fun list(project: String, path: String): List<Entry> = ask(listKey(project, path), msg("BrowseList", "project" to project, "path" to path))

    fun read(project: String, path: String, offset: Long, len: Int): FileChunk =
        ask(readKey(project, path, offset), msg("BrowseRead", "project" to project, "path" to path, "offset" to offset, "len" to len))

    fun download(project: String, path: String) {
        if (state.value.download != null) return notice("A download is already running")
        val name = path.substringAfterLast('/')
        state.update { it.copy(download = "$name 0%") }
        scope.launch(Dispatchers.IO) {
            val f = File(ctx.filesDir, "downloads/$name").apply { parentFile?.mkdirs() }
            try {
                f.outputStream().use { out ->
                    var off = 0L
                    do {
                        val c = read(project, path, off, BLOCK)
                        out.write(c.data)
                        off += c.data.size
                        state.update { it.copy(download = "$name ${if (c.total > 0) off * 100 / c.total else 100}%") }
                    } while (off < c.total && c.data.isNotEmpty())
                }
                publish(f)
                Logx.line("download", "bytes" to f.length())
                if (name.endsWith(".apk", true)) install(f) else f.delete().also { notice("Saved $name to Downloads") }
            } catch (e: Exception) {
                Logx.line("download.err", "err" to e.message?.replace(' ', '_'))
                f.delete()
                notice("Download failed: ${e.message}", error = true)
            }
            state.update { it.copy(download = null) }
        }
    }

    private fun publish(f: File) {
        val r = ctx.contentResolver
        val v = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, f.name)
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val uri = r.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, v) ?: error("Downloads unavailable")
        r.openOutputStream(uri)!!.use { out -> f.inputStream().use { it.copyTo(out) } }
        r.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
    }

    private fun install(f: File) {
        if (!ctx.packageManager.canRequestPackageInstalls()) {
            notice("Allow Soapbox to install apps, then download again")
            ctx.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${ctx.packageName}")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            return
        }
        val uri = FileProvider.getUriForFile(ctx, "${ctx.packageName}.files", f)
        ctx.startActivity(
            Intent(Intent.ACTION_VIEW).setDataAndType(uri, "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }

    fun pair(link: String): Boolean {
        val j = Proto.pairing(link)?.let(::JSONObject) ?: return false.also { notice("Not a pairing link", error = true) }
        val s = Server(j.getString("url"), j.getString("key"), j.getString("secret"))
        val list = store.servers.filter { it.key != s.key } + s
        store.servers = list
        selectServer(list.size - 1)
        return true
    }

    fun selectServer(i: Int) {
        store.current = i
        refreshServers()
        state.update { it.copy(projects = emptyList(), groups = emptyList(), speech = null) }
        link.connect(store.server())
    }

    fun forget(i: Int) {
        store.servers = store.servers.filterIndexed { j, _ -> j != i }
        selectServer(0)
    }

    fun busy(): Boolean = state.value.let { s -> s.recording != null || s.projects.any { it.session != "Stopped" } }

    fun close() = link.connect(null)

    fun open() {
        if (!link.active) link.connect(store.server())
    }

    companion object {
        const val BLOCK = 256 * 1024
        const val REPLY_NOTE = 2
        const val PAGE = "page"
        const val NEWEST = Long.MAX_VALUE
        const val NOTICE_MS = 6000L
        const val CACHED_LINES = 100
    }
}
