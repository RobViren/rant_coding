package app.soapbox

import android.content.Context
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build
import android.net.Uri
import android.telecom.DisconnectCause
import androidx.core.telecom.CallAttributesCompat
import androidx.core.telecom.CallControlResult
import androidx.core.telecom.CallControlScope
import androidx.core.telecom.CallEndpointCompat
import androidx.core.telecom.CallsManager
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/**
 * A self managed Telecom call per turn. Telecom owns the SCO link, so the headset sees a real call: its button
 * hang up arrives as onDisconnect (the end turn signal) and the Bluetooth mic reaches VOICE_COMMUNICATION capture.
 * Never mix AudioManager routing calls with this.
 */
class Call(ctx: Context, private val scope: CoroutineScope) {
    private val am = ctx.getSystemService(AudioManager::class.java)
    private val cm = runCatching { CallsManager(ctx).apply { registerAppWithTelecom(CallsManager.CAPABILITY_BASELINE) } }
        .onFailure { Logx.line("call.register_err", "err" to it.message?.replace(' ', '_')) }.getOrNull()

    private class Turn(val id: Long) {
        var control: CallControlScope? = null
        var ended = false
    }

    private var turn: Turn? = null
    private var job: Job? = null

    /**
     * onReady(true) fires once audio can flow: the call is active and, for a headset, its SCO link is open, or at
     * once on the phone mic when no call can be placed. onReady(false) means the headset link never opened.
     */
    fun begin(id: Long, onReady: (Boolean) -> Unit, onHangup: () -> Unit) {
        val m = cm ?: return onReady(true)
        end()
        val t = Turn(id)
        synchronized(this) { turn = t }
        val last = job
        job = scope.launch {
            // The last turn's call can still be up; addCall returns once it is gone.
            withTimeoutOrNull(1000) { last?.join() }
            if (synchronized(this@Call) { t.ended }) return@launch
            try {
                m.addCall(
                    CallAttributesCompat("Soapbox", ADDRESS, CallAttributesCompat.DIRECTION_OUTGOING),
                    onAnswer = {},
                    onDisconnect = { cause ->
                        Logx.line("call.hangup", "id" to id, "cause" to cause.code)
                        val mine = synchronized(this@Call) { !t.ended.also { t.ended = true; t.control = null } }
                        if (mine) onHangup()
                    },
                    onSetActive = {},
                    onSetInactive = {},
                ) {
                    val stale = synchronized(this@Call) { t.ended.also { if (!it) t.control = this } }
                    launch {
                        if (stale) {
                            disconnect(DisconnectCause(DisconnectCause.LOCAL))
                            return@launch
                        }
                        val active = setActive()
                        if (active is CallControlResult.Error) Logx.line("call.active_err", "code" to active.errorCode)
                        val list = withTimeoutOrNull(1500) { availableEndpoints.first { l -> l.any { it.type == CallEndpointCompat.TYPE_BLUETOOTH } } }
                            ?: withTimeoutOrNull(500) { availableEndpoints.first() }.orEmpty()
                        val pick = PREFER.firstNotNullOfOrNull { type -> list.firstOrNull { it.type == type } }
                        val routed = pick?.let { requestEndpointChange(it) }
                        Logx.line("call.active", "id" to id, "endpoint" to pick?.type, "routed" to (routed is CallControlResult.Success), "n" to list.size)
                        val ok = pick?.type != CallEndpointCompat.TYPE_BLUETOOTH || awaitSco(id)
                        if (!synchronized(this@Call) { t.ended }) onReady(ok)
                    }
                }
            } catch (e: Exception) {
                Logx.line("call.err", "err" to e.message?.replace(' ', '_'))
                if (!synchronized(this) { t.ended }) onReady(true)
            }
        }
    }

    /**
     * A routed endpoint only means Telecom accepted the request; the SCO link opens a few hundred ms later and
     * anything played or recorded before then is lost. Wait for it, then let it settle. No guessing on a timeout: a
     * start cue must mean the user is being heard.
     */
    private suspend fun awaitSco(id: Long): Boolean {
        val t0 = System.currentTimeMillis()
        val up = Build.VERSION.SDK_INT < 31 || withTimeoutOrNull(4000) {
            while (am.communicationDevice?.type != AudioDeviceInfo.TYPE_BLUETOOTH_SCO) delay(40)
            true
        } == true
        if (up) delay(250)
        Logx.line("call.sco", "id" to id, "up" to up, "ms" to System.currentTimeMillis() - t0)
        return up
    }

    /** Ends turn `id`'s call, or whichever is up; a call that already belongs to a newer turn is left alone. */
    fun end(id: Long? = null) {
        val c = synchronized(this) {
            val t = turn?.takeIf { id == null || it.id == id } ?: return
            turn = null
            t.ended = true
            t.control.also { t.control = null }
        } ?: return
        scope.launch { runCatching { c.disconnect(DisconnectCause(DisconnectCause.LOCAL)) } }
    }

    companion object {
        private val ADDRESS = Uri.fromParts("sip", "soapbox", null)
        private val PREFER = listOf(CallEndpointCompat.TYPE_BLUETOOTH, CallEndpointCompat.TYPE_WIRED_HEADSET, CallEndpointCompat.TYPE_SPEAKER)
    }
}
