package app.soapbox

import android.os.SystemClock
import java.io.File
import java.util.Locale

object Proto {
    init {
        System.loadLibrary("soapbox_jni")
    }

    @JvmStatic external fun keygen(): String
    @JvmStatic external fun publicKey(private: String): String
    @JvmStatic external fun pairing(link: String): String?
    @JvmStatic external fun start(private: String, server: String, secret: String?): Long
    @JvmStatic external fun hello(h: Long): ByteArray
    @JvmStatic external fun finish(h: Long, frame: ByteArray)
    @JvmStatic external fun seal(h: Long, msg: String, blob: ByteArray?): Array<ByteArray>
    @JvmStatic external fun open(h: Long, frame: ByteArray): Array<Any?>?
    @JvmStatic external fun free(h: Long)
}

object Logx {
    private val t0 = SystemClock.elapsedRealtime()
    private val lines = ArrayList<String>()
    private var file: File? = null

    fun init(dir: File) = synchronized(this) {
        file = File(dir, "log.pending").also { if (it.exists()) lines.addAll(it.readLines()) }
    }

    fun line(tag: String, vararg kv: Pair<String, Any?>) {
        val s = String.format(Locale.ROOT, "%.2f %s", (SystemClock.elapsedRealtime() - t0) / 1000.0, tag) +
            kv.joinToString("") { " ${it.first}=${it.second}" }
        android.util.Log.i("soapbox", s)
        synchronized(this) {
            if (lines.size < 5000) lines.add(s)
            file?.appendText(s + "\n")
        }
    }

    fun take(): List<String> = synchronized(this) { lines.toList().also { lines.clear(); file?.writeText("") } }
}
