package app.soapbox

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.AudioAttributes
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream

private val IMAGE = setOf("png", "jpg", "jpeg", "gif", "webp", "bmp")
private val AUDIO = setOf("mp3", "wav", "ogg", "oga", "opus", "m4a", "aac", "flac")
private val VIDEO = setOf("mp4", "webm", "mkv", "mov", "3gp")
private const val TEXT_MAX = 512 * 1024
private const val IMAGE_MAX = 40L * 1024 * 1024

private fun join(dir: String, name: String) = if (dir.isEmpty()) name else "$dir/$name"

private val BREAKS = Regex("(?<=[_-])|(?<=.)(?=\\.)|(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])")

/** Lets a name wrap only after _ or -, before a dot, and at camelCase boundaries, via zero width spaces. */
private fun breakable(name: String) = name.replace(BREAKS, "\u200B")

private fun size(n: Long) = when {
    n >= 1 shl 20 -> "%.1f MB".format(n / 1048576.0)
    n >= 1024 -> "${n / 1024} KB"
    else -> "$n B"
}

@Composable
fun Browse(core: Core, project: String, close: () -> Unit) {
    var path by rememberSaveable(project) { mutableStateOf("") }
    var file by remember { mutableStateOf<Entry?>(null) }
    val folders = rememberSaveableStateHolder()
    var clip by remember { mutableStateOf<Track?>(null) }
    DisposableEffect(Unit) { onDispose { clip?.release() } }
    val stop = { clip?.release(); clip = null }
    val up = {
        when {
            file != null -> file = null
            path.isNotEmpty() -> path = path.substringBeforeLast('/', "")
            else -> close()
        }
    }
    BackHandler(onBack = up)
    var full by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            if (path.isNotEmpty() || file != null) IconButton(up) { Ic(R.drawable.ic_arrow_back, "Back", tint = Muted) } else Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f).clickable { full = !full }.padding(vertical = 12.dp)) {
                Text(breakable(file?.name ?: path.substringAfterLast('/').ifEmpty { project }), fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                if (full) Text(breakable(listOf(project, path, file?.name.orEmpty()).filter { it.isNotEmpty() }.joinToString("/")), color = Dim, fontFamily = Mono, fontSize = 13.sp)
            }
        }
        HorizontalDivider(color = Line)
        Box(Modifier.weight(1f)) {
            val f = file
            if (f == null) folders.SaveableStateProvider(path) { Listing(core, project, path, rememberLazyListState(), clip, { path = join(path, it) }) { e ->
                val p = join(path, e.name)
                val c = clip
                when {
                    ext(e.name) !in AUDIO -> { if (ext(e.name) in VIDEO) stop(); file = e }
                    c?.path == p -> c.toggle()
                    else -> { c?.release(); clip = Track(core, project, p, e.size, video = false) }
                }
            } } else Viewer(core, project, join(path, f.name), f)
        }
        clip?.let { MiniPlayer(it, stop) }
    }
}

private fun ext(name: String) = name.substringAfterLast('.', "").lowercase()

@Composable
private fun Listing(core: Core, project: String, path: String, state: LazyListState, clip: Track?, open: (String) -> Unit, view: (Entry) -> Unit) {
    var entries by remember(path) { mutableStateOf(core.cachedList(project, path)) }
    var err by remember(path) { mutableStateOf<String?>(null) }
    LaunchedEffect(project, path) {
        runCatching { withContext(Dispatchers.IO) { core.list(project, path) } }
            .onSuccess { entries = it }
            .onFailure { if (entries == null) err = it.message else core.notice("Could not refresh this folder: ${it.message}") }
    }
    err?.let { return Text(it, Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error) }
    val list = entries ?: return Text("Loading", Modifier.padding(16.dp), color = Dim)
    LazyColumn(Modifier.fillMaxSize(), state) {
        items(list, key = { it.name }) { e ->
            val current = clip?.path == join(path, e.name)
            Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { if (e.dir) open(e.name) else view(e) }.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                when {
                    e.dir -> Ic(R.drawable.ic_folder, null, tint = Dim, size = 20.dp)
                    current -> Ic(if (clip!!.playing) R.drawable.ic_pause else R.drawable.ic_play_arrow, null, tint = Act, size = 20.dp)
                    ext(e.name) in AUDIO -> Ic(R.drawable.ic_play_arrow, null, tint = Dim, size = 20.dp)
                    else -> Spacer(Modifier.width(20.dp))
                }
                Text(breakable(e.name), Modifier.padding(start = 12.dp, end = 8.dp).weight(1f).padding(vertical = 10.dp), color = if (current) Act else Ink)
                if (!e.dir) {
                    Text(size(e.size), color = Dim, fontFamily = Mono, fontSize = 13.sp)
                    IconButton({ core.download(project, join(path, e.name)) }) { Ic(R.drawable.ic_download, "Save", tint = Muted, size = 22.dp) }
                }
            }
        }
    }
}

@Composable
private fun MiniPlayer(c: Track, close: () -> Unit) {
    Polling(c)
    Column(Modifier.fillMaxWidth().background(S1)) {
        HorizontalDivider(color = Line)
        Row(Modifier.fillMaxWidth().padding(start = 4.dp, end = 4.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(c::toggle) { Ic(if (c.playing) R.drawable.ic_pause else R.drawable.ic_play_arrow, if (c.playing) "Pause" else "Play", tint = Act) }
            Text(c.err ?: c.path.substringAfterLast('/'), Modifier.weight(1f), color = if (c.err != null) Rec else Ink, maxLines = 1, overflow = TextOverflow.Ellipsis, fontSize = 14.sp)
            Text(if (c.ready) "${clock(c.pos)} / ${clock(c.dur)}" else "Loading", color = Dim, fontFamily = Mono, fontSize = 12.sp)
            IconButton(close) { Ic(R.drawable.ic_close, "Stop", tint = Muted, size = 22.dp) }
        }
        Slider(c.pos, c::seek, Modifier.fillMaxWidth().padding(horizontal = 16.dp), valueRange = 0f..c.dur)
    }
}

private fun clock(ms: Float) = (ms / 1000).toInt().let { "%d:%02d".format(it / 60, it % 60) }

@Composable
private fun Viewer(core: Core, project: String, path: String, e: Entry) {
    val ext = ext(e.name)
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(size(e.size), Modifier.weight(1f), color = Dim, fontFamily = Mono, fontSize = 13.sp)
            TextButton({ core.download(project, path) }) { Text(if (ext == "apk") "Download and install" else "Save to Downloads") }
        }
        when {
            ext == "apk" -> Text("Android package", Modifier.padding(16.dp), color = Muted)
            ext in IMAGE -> Picture(core, project, path, e.size)
            ext in AUDIO -> Media(core, project, path, e.size, video = false)
            ext in VIDEO -> Media(core, project, path, e.size, video = true)
            else -> TextFile(core, project, path)
        }
    }
}

private fun readAll(core: Core, project: String, path: String, cap: Long): ByteArray {
    val out = ByteArrayOutputStream()
    var off = 0L
    do {
        val c = core.read(project, path, off, Core.BLOCK)
        out.write(c.data)
        off += c.data.size
    } while (off < minOf(c.total, cap) && c.data.isNotEmpty())
    return out.toByteArray()
}

@Composable
private fun TextFile(core: Core, project: String, path: String) {
    var text by remember(path) { mutableStateOf<String?>(null) }
    LaunchedEffect(path) {
        text = runCatching {
            val b = withContext(Dispatchers.IO) { readAll(core, project, path, TEXT_MAX.toLong()) }
            if (b.take(8192).any { it == 0.toByte() }) "Binary file. Use Save to download it." else String(b.copyOf(minOf(b.size, TEXT_MAX)))
        }.getOrElse { it.message ?: "read failed" }
    }
    val t = text ?: return Text("Loading", Modifier.padding(16.dp), color = Dim)
    SelectionContainer(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).horizontalScroll(rememberScrollState())) {
        Text(t, Modifier.padding(12.dp), fontFamily = Mono, fontSize = 13.sp, softWrap = false)
    }
}

@Composable
private fun Picture(core: Core, project: String, path: String, total: Long) {
    var bmp by remember(path) { mutableStateOf<Bitmap?>(null) }
    var err by remember(path) { mutableStateOf<String?>(null) }
    LaunchedEffect(path) {
        if (total > IMAGE_MAX) {
            err = "Too large to show, use Save"
            return@LaunchedEffect
        }
        runCatching {
            withContext(Dispatchers.IO) { readAll(core, project, path, IMAGE_MAX).let { BitmapFactory.decodeByteArray(it, 0, it.size) } }
        }.onSuccess { bmp = it; if (it == null) err = "Cannot decode image" }.onFailure { err = it.message }
    }
    err?.let { return Text(it, Modifier.padding(16.dp), color = Muted) }
    val b = bmp ?: return Text("Loading", Modifier.padding(16.dp), color = Dim)
    Zoomable { Image(b.asImageBitmap(), path, Modifier.fillMaxSize().padding(8.dp)) }
}

/** Pinch to zoom around the fingers, drag to pan while zoomed, double tap to zoom in or reset. */
@Composable
private fun Zoomable(content: @Composable () -> Unit) {
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    var size by remember { mutableStateOf(IntSize.Zero) }
    val clamp = { o: Offset, k: Float ->
        val mx = size.width * (k - 1) / 2
        val my = size.height * (k - 1) / 2
        Offset(o.x.coerceIn(-mx, mx), o.y.coerceIn(-my, my))
    }
    val zoomTo = { target: Float, at: Offset ->
        val k = target.coerceIn(1f, 8f)
        val center = Offset(size.width / 2f, size.height / 2f)
        offset = clamp(offset * (k / scale) + (at - center) * (1 - k / scale), k)
        scale = k
    }
    Box(
        Modifier.fillMaxSize().clipToBounds().onSizeChanged { size = it }
            .pointerInput(Unit) { detectTapGestures(onDoubleTap = { zoomTo(if (scale > 1.01f) 1f else 2.5f, it) }) }
            .pointerInput(Unit) {
                detectTransformGestures { centroid, pan, zoom, _ ->
                    zoomTo(scale * zoom, centroid)
                    offset = clamp(offset + pan, scale)
                }
            }
            .graphicsLayer(scaleX = scale, scaleY = scale, translationX = offset.x, translationY = offset.y),
    ) { content() }
}

/** Feeds MediaPlayer from ranged reads over the secure channel, caching a few blocks so seeks stay cheap. */
private class RemoteSource(val core: Core, val project: String, val path: String, val total: Long) : MediaDataSource() {
    private val blocks = object : LinkedHashMap<Long, ByteArray>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Long, ByteArray>?) = size > 16
    }

    override fun getSize() = total

    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
        if (position >= total) return -1
        val n = position / Core.BLOCK
        val data = synchronized(blocks) { blocks[n] }
            ?: runCatching { core.read(project, path, n * Core.BLOCK, Core.BLOCK).data }.getOrNull()?.also { synchronized(blocks) { blocks[n] = it } }
            ?: return -1
        val start = (position - n * Core.BLOCK).toInt()
        val k = minOf(size, data.size - start)
        if (k <= 0) return -1
        System.arraycopy(data, start, buffer, offset, k)
        return k
    }

    override fun close() {}
}

/** MediaPlayer over RemoteSource with its state exposed to Compose; starts playing once prepared. */
private class Track(core: Core, project: String, val path: String, total: Long, video: Boolean) {
    val mp = MediaPlayer()
    var ready by mutableStateOf(false)
    var playing by mutableStateOf(false)
    var pos by mutableFloatStateOf(0f)
    var dur by mutableFloatStateOf(1f)
    var aspect by mutableFloatStateOf(16f / 9)
    var err by mutableStateOf<String?>(null)

    init {
        mp.setAudioAttributes(
            AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(if (video) AudioAttributes.CONTENT_TYPE_MOVIE else AudioAttributes.CONTENT_TYPE_MUSIC).build()
        )
        mp.setDataSource(RemoteSource(core, project, path, total))
        mp.setOnPreparedListener {
            dur = it.duration.coerceAtLeast(1).toFloat()
            ready = true
            it.start()
            playing = true
        }
        mp.setOnVideoSizeChangedListener { _, w, h -> if (w > 0 && h > 0) aspect = w.toFloat() / h }
        mp.setOnCompletionListener { playing = false }
        mp.setOnErrorListener { _, what, extra -> err = "Cannot play ($what/$extra)"; true }
        mp.prepareAsync()
    }

    fun toggle() {
        if (!ready) return
        if (playing) mp.pause() else mp.start()
        playing = !playing
    }

    fun seek(ms: Float) {
        pos = ms
        if (ready) mp.seekTo(ms.toInt())
    }

    fun release() {
        ready = false
        playing = false
        mp.release()
    }
}

@Composable
private fun Polling(c: Track) {
    LaunchedEffect(c, c.ready) {
        while (c.ready) {
            runCatching { c.pos = c.mp.currentPosition.toFloat() }
            delay(500)
        }
    }
}

@Composable
private fun Media(core: Core, project: String, path: String, total: Long, video: Boolean) {
    val c = remember(path) { Track(core, project, path, total, video) }
    DisposableEffect(c) { onDispose { c.release() } }
    Polling(c)
    Column(Modifier.fillMaxWidth().padding(8.dp)) {
        c.err?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (video) AndroidView(
            factory = { ctx ->
                SurfaceView(ctx).apply {
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(h: SurfaceHolder) { runCatching { c.mp.setDisplay(h) } }
                        override fun surfaceChanged(h: SurfaceHolder, format: Int, width: Int, height: Int) {}
                        override fun surfaceDestroyed(h: SurfaceHolder) { runCatching { c.mp.setDisplay(null) } }
                    })
                }
            },
            modifier = Modifier.fillMaxWidth().aspectRatio(c.aspect),
        )
        if (!c.ready && c.err == null) Text("Loading", color = Dim)
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconButton(c::toggle) { Ic(if (c.playing) R.drawable.ic_pause else R.drawable.ic_play_arrow, if (c.playing) "Pause" else "Play") }
            Slider(c.pos, c::seek, Modifier.weight(1f), valueRange = 0f..c.dur)
        }
    }
}
