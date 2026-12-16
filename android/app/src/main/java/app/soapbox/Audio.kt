package app.soapbox

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.SystemClock
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import kotlin.math.log10
import kotlin.math.pow

private fun track(rate: Int, usage: Int, bytes: Int, mode: Int): AudioTrack = AudioTrack.Builder()
    .setAudioAttributes(AudioAttributes.Builder().setUsage(usage).setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
    .setAudioFormat(AudioFormat.Builder().setSampleRate(rate).setEncoding(AudioFormat.ENCODING_PCM_16BIT).setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build())
    .setBufferSizeInBytes(bytes)
    .setTransferMode(mode)
    .build()

/** Files built by android/cues.py, all equally loud; `label` and `about` describe each one in settings. */
enum class Cue(val raw: Int, val label: String, val about: String) {
    Start(R.raw.cue_start, "Turn started", "The microphone is live, start talking"),
    Offline(R.raw.cue_offline, "Turn started offline", "Recording, but it sends when the server is back"),
    Landed(R.raw.cue_landed, "Turn landed", "Claude has your turn"),
    Stop(R.raw.cue_stop, "Turn stopped", "You cancelled the turn, or it is slow to land"),
    Error(R.raw.cue_error, "Error", "The turn failed or could not start"),
    Misfire(R.raw.cue_misfire, "Nothing heard", "The turn had no speech, so nothing was sent"),
    Permission(R.raw.cue_permission, "Permission needed", "Claude is waiting for you to allow something"),
    Reply(R.raw.cue_reply, "Reply arrived", "During a turn or for another project, only while Notify is off"),
}

/**
 * Plays one cue at a time. Android gives calls and media separate volumes, so a cue follows the route: the call
 * while one is up, media otherwise. A cue played while the route is changing is lost or clipped, so it waits.
 */
object Cues {
    enum class Route { Media, Changing, Call }

    /** The files are at this level; everything below it is attenuation, so no setting can clip. */
    const val TOP_DB = 4
    const val LOW_DB = -15
    private const val RATE = 48000
    private const val WAV_HEADER = 44
    private const val MAX_WAIT_MS = 8000
    @Volatile var route = Route.Media
    private val worker = Executors.newSingleThreadExecutor()
    private val active = AtomicInteger()
    val busy get() = active.get() > 0
    private lateinit var pcm: Map<Cue, ByteArray>
    private lateinit var level: (Cue) -> Int

    fun init(ctx: Context, level: (Cue) -> Int) {
        this.level = level
        pcm = Cue.entries.associateWith { c -> ctx.resources.openRawResource(c.raw).use { it.readBytes() }.let { it.copyOfRange(WAV_HEADER, it.size) } }
    }

    fun play(c: Cue) {
        active.incrementAndGet()
        worker.execute {
            try {
                render(c)
            } finally {
                active.decrementAndGet()
            }
        }
    }

    private fun render(c: Cue) {
        val t0 = SystemClock.elapsedRealtime()
        while (route == Route.Changing && SystemClock.elapsedRealtime() - t0 < MAX_WAIT_MS) Thread.sleep(20)
        val on = route
        Logx.line("cue", "cue" to c, "route" to on, "waited" to SystemClock.elapsedRealtime() - t0)
        val bytes = pcm.getValue(c)
        val t = track(RATE, if (on == Route.Call) AudioAttributes.USAGE_VOICE_COMMUNICATION else AudioAttributes.USAGE_MEDIA, bytes.size, AudioTrack.MODE_STATIC)
        t.write(bytes, 0, bytes.size)
        t.setVolume(10f.pow((level(c) - TOP_DB) / 20f))
        t.play()
        // The extra covers output latency, so neither release() nor the call ending cuts the tail.
        Thread.sleep(bytes.size / 2 * 1000L / RATE + 200)
        t.release()
    }
}

/** A reply's audio lives on disk as numbered pcm chunk files next to a small meta file, so it survives restarts. */
class Clip(val id: Long, val project: String, val at: Long, val rate: Int, val dir: File) {
    @Volatile var text = ""
    @Volatile var chunks = 0
    @Volatile var done = false
    @Volatile var played = false

    fun pcm(i: Int): ByteArray = File(dir, "$i.pcm").readBytes()

    fun save() = File(dir, "meta").writeText(
        JSONObject().put("project", project).put("at", at).put("rate", rate).put("text", text).put("done", done).put("played", played).toString()
    )
}

class Clips(private val root: File) {
    private val map = sortedMapOf<Long, Clip>()

    init {
        root.mkdirs()
        for (d in root.listFiles().orEmpty()) {
            val id = d.name.toLongOrNull()
            val m = runCatching { JSONObject(File(d, "meta").readText()) }.getOrNull()
            if (id == null || m == null) {
                d.deleteRecursively()
                continue
            }
            map[id] = Clip(id, m.getString("project"), m.getLong("at"), m.getInt("rate"), d).apply {
                text = m.getString("text")
                played = m.getBoolean("played")
                chunks = generateSequence(0) { it + 1 }.takeWhile { File(d, "$it.pcm").exists() }.count()
                done = true
            }
        }
    }

    fun get(id: Long): Clip? = synchronized(this) { map[id] }

    fun all(): List<Clip> = synchronized(this) { map.values.toList() }

    /** Stores a chunk if it is the next one; returns the clip when this call created it. */
    fun chunk(id: Long, project: String, index: Int, text: String, rate: Int, pcm: ByteArray): Clip? {
        val (c, new) = synchronized(this) {
            map[id]?.let { it to false } ?: Clip(id, project, System.currentTimeMillis(), rate, File(root, "$id").apply { mkdirs() }).also {
                map[id] = it
                while (map.size > 200) map.remove(map.firstKey())?.dir?.deleteRecursively()
            } to true
        }
        synchronized(c) {
            if (index == 0 && text.isNotEmpty()) c.text = text
            if (index == c.chunks) {
                File(c.dir, "tmp").apply { writeBytes(pcm); renameTo(File(c.dir, "$index.pcm")) }
                c.chunks++
            }
            if (new || index == 0) c.save()
        }
        return c.takeIf { new }
    }

    fun done(id: Long) = get(id)?.let { synchronized(it) { it.done = true; it.save() } }

    fun played(c: Clip) = synchronized(c) { if (!c.played) { c.played = true; c.save() } }

    fun remove(project: String): List<Long> = synchronized(this) {
        map.values.filter { it.project == project }.onEach { map.remove(it.id); it.dir.deleteRecursively() }.map { it.id }
    }
}

/**
 * One FIFO in arrival order, never holding the same clip twice. play() jumps a clip to the front and cuts the
 * current one; play() on the current clip skips it. Audio waits while paused (a turn and its route switch back) and
 * while a cue plays, so a cue never masks a reply and nothing is written into a route that is still changing.
 */
class Player(private val clips: Clips, private val changed: () -> Unit) {
    private val queue = LinkedBlockingDeque<Long>()
    @Volatile var current: Long? = null
        private set
    @Volatile var paused = false
    @Volatile private var cut = false
    @Volatile private var startedAt = 0L
    /** Fraction of the current clip's chunks written so far; a clip still streaming in can step back. */
    @Volatile var progress = 0f
        private set
    private var out: AudioTrack? = null

    init {
        thread(name = "player", isDaemon = true) { loop() }
    }

    val queued get() = queue.size

    fun enqueue(id: Long) {
        synchronized(this) { if (id != current && id !in queue) queue.add(id) }
        changed()
    }

    fun play(id: Long) {
        synchronized(this) {
            if (id == current) {
                cut = true
            } else {
                queue.remove(id)
                queue.addFirst(id)
                if (current != null) cut = true
            }
        }
        changed()
    }

    /** A turn starting cuts the current clip; one barely heard goes back to the front to replay from its start. */
    fun interrupt() = synchronized(this) {
        val id = current ?: return@synchronized
        if (startedAt == 0L || SystemClock.elapsedRealtime() - startedAt < RESTART_MS) {
            queue.remove(id)
            queue.addFirst(id)
        }
        cut = true
    }

    fun drop(ids: List<Long>) {
        synchronized(this) {
            queue.removeAll(ids.toSet())
            if (current in ids) cut = true
        }
        changed()
    }

    private fun loop() {
        while (true) {
            val id = queue.take()
            val c = clips.get(id) ?: continue
            synchronized(this) {
                current = id
                progress = 0f
                cut = false
                startedAt = 0L
            }
            clips.played(c)
            changed()
            var i = 0
            while (!cut) {
                if (i >= c.chunks) {
                    if (c.done) break
                    Thread.sleep(50)
                    continue
                }
                if (paused || Cues.busy) {
                    Thread.sleep(100)
                    continue
                }
                if (startedAt == 0L) startedAt = SystemClock.elapsedRealtime()
                val pcm = runCatching { c.pcm(i) }.getOrNull() ?: break
                if (write(c.rate, pcm)) progress = ++i / c.chunks.toFloat()
            }
            if (cut) out?.run { pause(); flush(); play() }
            synchronized(this) { current = null }
            changed()
        }
    }

    private fun write(rate: Int, pcm: ByteArray): Boolean {
        val t = out?.takeIf { it.sampleRate == rate } ?: run {
            out?.release()
            track(rate, AudioAttributes.USAGE_MEDIA, rate, AudioTrack.MODE_STREAM).also { out = it; it.play() }
        }
        var off = 0
        while (off < pcm.size) {
            if (paused || cut) {
                t.pause(); t.flush(); t.play()
                return false
            }
            val n = t.write(pcm, off, minOf(4800, pcm.size - off))
            if (n < 0) return true
            off += n
        }
        return true
    }

    companion object {
        const val RESTART_MS = 3000
    }
}

/**
 * Captures mono PCM16 into numbered 2.5 s chunk files written via rename, so a crash leaves only whole chunks.
 * close() and reopen() swap the AudioRecord under a running turn (the route is being rebuilt) without breaking the
 * chunk sequence. probe() reports on the next PROBE_FRAMES 100 ms frames: how many were digital silence.
 */
class Recorder(
    private val dir: File,
    private val am: AudioManager,
    private val onChunk: (Int) -> Unit,
    private val onEnd: (Int) -> Unit,
    private val onProbe: (dead: Boolean, silent: Int, maxDb: Int) -> Unit,
) {
    @Volatile private var stop = false
    @Volatile private var discard = false
    @Volatile private var closed = false
    @Volatile private var gen = 0
    @Volatile private var armed = false
    @Volatile private var probeSeq = 0
    private var rate = 0
    private lateinit var worker: Thread

    @SuppressLint("MissingPermission")
    private fun open(): AudioRecord {
        val min = AudioRecord.getMinBufferSize(rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val rec = AudioRecord(MediaRecorder.AudioSource.VOICE_COMMUNICATION, rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, maxOf(min, rate))
        if (rec.state != AudioRecord.STATE_INITIALIZED) {
            rec.release()
            error("microphone unavailable")
        }
        return rec
    }

    fun start() {
        val sco = am.getDevices(AudioManager.GET_DEVICES_INPUTS).any { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }
        rate = if (sco) 16000 else 48000
        File(dir, "rate").writeText("$rate")
        val first = open()
        Logx.line("rec.start", "rate" to rate, "sco" to sco)
        worker = thread(name = "recorder") {
            val chunk = ByteArray(rate * 5)
            var fill = 0
            var index = 0
            var rec: AudioRecord? = first.apply { startRecording() }
            var recGen = gen
            val frame = rate / 10
            var seen = 0
            var left = 0
            var frameN = 0
            var frameSq = 0.0
            var silent = 0
            var maxDb = -120.0
            while (!stop) {
                if (rec != null && (closed || recGen != gen)) {
                    rec.stop()
                    rec.release()
                    rec = null
                }
                if (closed) {
                    Thread.sleep(20)
                    continue
                }
                if (rec == null) {
                    recGen = gen
                    rec = runCatching { open() }.onFailure { Logx.line("rec.err", "err" to it.message?.replace(' ', '_')) }.getOrNull()
                    if (rec == null) {
                        closed = true
                        onProbe(true, PROBE_FRAMES, -120)
                        continue
                    }
                    rec.startRecording()
                }
                val n = rec.read(chunk, fill, minOf(chunk.size - fill, 3200))
                if (n < 0) break
                if (probeSeq != seen) {
                    seen = probeSeq
                    left = if (armed) PROBE_FRAMES else 0
                    frameN = 0; frameSq = 0.0; silent = 0; maxDb = -120.0
                }
                if (left > 0) {
                    var i = fill
                    while (i + 1 < fill + n && left > 0) {
                        val v = ((chunk[i + 1].toInt() shl 8) or (chunk[i].toInt() and 0xff)).toDouble()
                        frameSq += v * v
                        i += 2
                        if (++frameN < frame) continue
                        val db = 10 * log10(frameSq / frame / (32768.0 * 32768.0) + 1e-12)
                        maxDb = maxOf(maxDb, db)
                        if (db < SILENT_DB) silent++
                        frameN = 0; frameSq = 0.0
                        if (--left == 0) {
                            armed = false
                            onProbe(silent >= DEAD_FRAMES, silent, maxDb.toInt())
                        }
                    }
                }
                fill += n
                if (fill == chunk.size) {
                    save(index++, chunk, fill)
                    fill = 0
                }
            }
            rec?.stop()
            rec?.release()
            if (discard) return@thread
            if (fill > 0) save(index++, chunk, fill)
            File(dir, "end").writeText("$index")
            Logx.line("rec.end", "chunks" to index)
            onEnd(index)
        }
    }

    private fun save(i: Int, buf: ByteArray, n: Int) {
        val tmp = File(dir, "tmp")
        tmp.writeBytes(buf.copyOf(n))
        tmp.renameTo(File(dir, "%06d.pcm".format(i)))
        onChunk(i)
    }

    fun probe() {
        armed = true
        probeSeq++
    }

    fun close() {
        armed = false
        probeSeq++
        closed = true
    }

    fun reopen() {
        if (!closed) return
        gen++
        closed = false
    }

    fun end(discard: Boolean) {
        this.discard = discard
        stop = true
    }

    fun join() = worker.join()

    companion object {
        /**
         * A live headset route never goes this quiet: across 137 kept turns its gated silence sits near -89 dBFS and
         * no 2 s window had more than one frame under -95. A dead route (zeros) averaged -98 over a whole turn.
         */
        const val SILENT_DB = -95.0
        const val PROBE_FRAMES = 20
        const val DEAD_FRAMES = 15
    }
}
