package app.soapbox

import android.content.Context
import android.os.SystemClock
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.TimeUnit

data class Server(val url: String, val key: String, val secret: String?) {
    val name get() = url.substringAfter("://").substringBefore("/")
}

class Store(ctx: Context) {
    private val p = ctx.getSharedPreferences("soapbox", Context.MODE_PRIVATE)
    val privateKey: String = p.getString("private", null) ?: Proto.keygen().also { put("private", it) }

    private fun put(k: String, v: String) = p.edit().putString(k, v).apply()

    var servers: List<Server>
        get() = JSONArray(p.getString("servers", "[]")).let { a ->
            (0 until a.length()).map { a.getJSONObject(it) }
                .map { Server(it.getString("url"), it.getString("key"), it.optString("secret").ifEmpty { null }) }
        }
        set(v) = put("servers", JSONArray(v.map { JSONObject().put("url", it.url).put("key", it.key).put("secret", it.secret ?: "") }).toString())
    var current: Int
        get() = p.getInt("current", 0)
        set(v) = p.edit().putInt("current", v).apply()
    var autoplay: Boolean
        get() = p.getBoolean("autoplay", true)
        set(v) = p.edit().putBoolean("autoplay", v).apply()
    var mfb: Boolean
        get() = p.getBoolean("mfb", true)
        set(v) = p.edit().putBoolean("mfb", v).apply()
    var notify: Boolean
        get() = p.getBoolean("notify", false)
        set(v) = p.edit().putBoolean("notify", v).apply()
    var lastProject: String?
        get() = p.getString("last", null)?.ifEmpty { null }
        set(v) = put("last", v ?: "")
    var page: String?
        get() = p.getString("page", null)?.ifEmpty { null }
        set(v) = put("page", v ?: "")
    var collapsed: Set<Long>
        get() = p.getString("collapsed", "$ARCHIVE_GROUP")!!.split(',').mapNotNull { it.toLongOrNull() }.toSet()
        set(v) = put("collapsed", v.joinToString(","))
    var replyHigh: Long
        get() = p.getLong("replyHigh", 0)
        set(v) = p.edit().putLong("replyHigh", v).apply()

    fun level(c: Cue): Int = p.getInt("cue:${c.name}", 0)
    fun setLevel(c: Cue, db: Int) = p.edit().putInt("cue:${c.name}", db).apply()

    fun server(): Server? = servers.getOrNull(current)

    fun draft(project: String): String = p.getString("draft:$project", "")!!
    fun setDraft(project: String, text: String) = p.edit().apply { if (text.isEmpty()) remove("draft:$project") else putString("draft:$project", text) }.apply()
}

/** One WebSocket at a time carrying Noise frames; reconnects with capped backoff and treats 40 s of silence as dead. */
class Link(private val core: Core) {
    private val http = OkHttpClient.Builder().connectTimeout(10, TimeUnit.SECONDS).build()
    private val lock = Any()
    private var ws: WebSocket? = null
    private var h = 0L
    private var server: Server? = null
    val active get() = synchronized(lock) { server != null }
    private var backoff = 1000L
    private var retry: Job? = null
    @Volatile private var lastRx = 0L
    @Volatile var up = false
        private set

    init {
        core.scope.launch {
            while (true) {
                delay(5000)
                val w = synchronized(lock) { ws }
                if (w != null && SystemClock.elapsedRealtime() - lastRx > 40000) fail(w, "silent")
            }
        }
    }

    fun connect(s: Server?): Unit = synchronized(lock) {
        server = s
        retry?.cancel()
        drop()
        if (s != null) open(s) else core.setLink("unpaired")
    }

    private fun open(s: Server) {
        core.setLink("connecting")
        try {
            h = Proto.start(core.store.privateKey, s.key, s.secret)
            lastRx = SystemClock.elapsedRealtime()
            ws = http.newWebSocket(Request.Builder().url(s.url).build(), Listener(s, Proto.hello(h)))
        } catch (e: Exception) {
            Logx.line("link.err", "err" to e.message)
            core.setLink("bad server")
        }
    }

    private fun drop() {
        ws?.cancel()
        ws = null
        if (h != 0L) Proto.free(h)
        h = 0
        up = false
    }

    private fun fail(w: WebSocket, why: String?) { synchronized(lock) {
        if (w !== ws) return
        Logx.line("link.down", "why" to why?.replace(' ', '_'), "backoff_ms" to backoff)
        drop()
        core.setLink("offline")
        val s = server ?: return
        val wait = backoff
        backoff = minOf(backoff * 2, 30000)
        retry = core.scope.launch {
            delay(wait)
            synchronized(lock) { if (server === s && ws == null) open(s) }
        }
    } }

    fun send(json: String, blob: ByteArray? = null): Boolean { synchronized(lock) {
        val w = ws
        if (!up || w == null) return false
        try {
            return Proto.seal(h, json, blob).all { w.send(it.toByteString()) }
        } catch (e: Exception) {
            Logx.line("link.seal_err", "err" to e.message)
            return false
        }
    } }

    private inner class Listener(val s: Server, val hello: ByteArray) : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) {
            webSocket.send(hello.toByteString())
        }

        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            var justUp = false
            val msg = synchronized(lock) {
                if (webSocket !== ws) return
                lastRx = SystemClock.elapsedRealtime()
                try {
                    if (up) Proto.open(h, bytes.toByteArray()) else {
                        Proto.finish(h, bytes.toByteArray())
                        up = true
                        justUp = true
                        if (server === s && s.secret != null) server = s.copy(secret = null)
                        backoff = 1000
                        null
                    }
                } catch (e: Exception) {
                    fail(webSocket, e.message)
                    return
                }
            }
            if (justUp) core.onUp(s)
            if (msg != null) core.onMessage(msg[0] as String, msg[1] as ByteArray?)
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            fail(webSocket, t.message)
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            fail(webSocket, "closing$code")
        }
    }
}
