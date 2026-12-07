package app.soapbox

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.SystemClock
import android.view.KeyEvent
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/** Keeps the process, connection and microphone access alive in the background and owns the media button. */
class TalkService : Service() {
    private lateinit var session: MediaSession
    private var job: Job? = null
    private val core get() = (application as SoapboxApp).core
    private val nm get() = getSystemService(NotificationManager::class.java)

    override fun onBind(intent: Intent?) = null

    override fun onCreate() {
        super.onCreate()
        nm.createNotificationChannel(NotificationChannel("talk", "Talk", NotificationManager.IMPORTANCE_LOW))
        startForeground(1, note(Note(null, 0, 0, "connecting", 0, 0)), ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
        session = MediaSession(this, "soapbox").apply {
            setCallback(object : MediaSession.Callback() {
                override fun onMediaButtonEvent(mediaButtonIntent: Intent): Boolean {
                    @Suppress("DEPRECATION")
                    val e = mediaButtonIntent.getParcelableExtra<KeyEvent>(Intent.EXTRA_KEY_EVENT) ?: return false
                    if (e.action == KeyEvent.ACTION_DOWN && e.repeatCount == 0 && e.keyCode in BUTTONS) core.mfb()
                    return true
                }
            })
            // Media buttons go to the session that most recently reported playing; claim it once and never let go.
            setPlaybackState(
                PlaybackState.Builder()
                    .setActions(PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE)
                    .setState(PlaybackState.STATE_PLAYING, 0, 1f)
                    .build()
            )
            isActive = true
        }
        job = core.scope.launch {
            core.state.map { Note(it.recording, it.recordingSince, it.projects.count { p -> p.session != "Stopped" }, it.link, it.pending.values.sum(), it.failed.size) }
                .distinctUntilChanged().collect { nm.notify(1, note(it)) }
        }
    }

    private data class Note(val project: String?, val since: Long, val sessions: Int, val link: String, val pending: Int, val failed: Int)

    private fun note(n: Note): Notification {
        val (project, since, sessions) = n
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val title = when {
            project != null -> "Recording $project" + if (n.link != "online") ", offline" else ""
            n.link == "online" -> "Soapbox ready"
            n.link == "connecting" -> "Soapbox reconnecting"
            else -> "Soapbox server unreachable (${n.link})"
        }
        val text = listOfNotNull(
            if (sessions > 0) "$sessions session${if (sessions > 1) "s" else ""} running" else null,
            if (n.failed > 0) "${n.failed} failed turn${if (n.failed > 1) "s" else ""} to resend" else null,
            (n.pending - n.failed).takeIf { it > 0 }?.let { "$it turn${if (it > 1) "s" else ""} pending" },
        ).joinToString(", ").ifEmpty { null }
        return Notification.Builder(this, "talk")
            .setSmallIcon(android.R.drawable.ic_btn_speak_now)
            .setContentTitle(title)
            .setContentText(text)
            .setOngoing(true)
            .setContentIntent(open)
            .setUsesChronometer(project != null)
            .setShowWhen(project != null)
            .setWhen(System.currentTimeMillis() - (SystemClock.elapsedRealtime() - since))
            .build()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int) = START_NOT_STICKY

    override fun onTaskRemoved(rootIntent: Intent?) {
        if (!core.busy()) stopSelf()
    }

    override fun onDestroy() {
        job?.cancel()
        session.release()
        super.onDestroy()
    }

    companion object {
        val BUTTONS = setOf(KeyEvent.KEYCODE_MEDIA_PLAY, KeyEvent.KEYCODE_MEDIA_PAUSE, KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, KeyEvent.KEYCODE_HEADSETHOOK)
    }
}
