package app.soapbox

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap

/** Last known views (chat transcripts, folder listings) as strings, in memory and under the app cache dir, shown while the server refreshes them. */
class Cache(private val dir: File, private val scope: CoroutineScope) {
    private val mem = ConcurrentHashMap<String, String>()
    private val io = Dispatchers.IO.limitedParallelism(1)

    private fun file(key: String) = File(dir, MessageDigest.getInstance("SHA-1").digest(key.toByteArray()).joinToString("") { "%02x".format(it) })

    fun get(key: String): String? = mem[key] ?: runCatching { file(key).readText() }.getOrNull()?.also { mem.putIfAbsent(key, it) }

    fun put(key: String, value: String) {
        if (mem.put(key, value) == value) return
        scope.launch(io) {
            dir.mkdirs()
            val f = file(key)
            val tmp = File(dir, f.name + ".tmp")
            tmp.writeText(mem[key] ?: return@launch)
            tmp.renameTo(f)
        }
    }
}
