package com.hoss.remote_come_troll_phone

import android.app.AlarmManager
import android.app.Notification
import android.app.PendingIntent
import android.app.RemoteInput
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock

/**
 * Keeps the app running behind other apps, so its private connection to the computer
 * stays open. The Dart side reads the sessions. This side holds the process and wakes it.
 */
class AlertService : Service() {
    private val main = Handler(Looper.getMainLooper())

    // A phone that moves from Wi-Fi to mobile data loses its path to the computer.
    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            main.post { wake(this@AlertService, "network") }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        running = this
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(network)
        schedule(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val notice = pending ?: Alerts.live(this, "Connecting", emptyList(), "")
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(Alerts.LIVE, notice, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(Alerts.LIVE, notice)
        }
        // A new process would have no Flutter side, so Android must not restart this alone.
        return START_NOT_STICKY
    }

    /** The person swiped the app away, which ends the console and its connection. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        Alerts.note(this, "swiped away")
        stopSelf()
    }

    override fun onDestroy() {
        running = null
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network)
        getSystemService(AlarmManager::class.java).cancel(alarm(this))
        super.onDestroy()
    }

    companion object {
        private const val CHECK_MS = 10 * 60 * 1000L
        private var running: AlertService? = null
        private var pending: Notification? = null

        /** Start with this notification, or change the one that shows. */
        fun show(context: Context, notice: Notification) {
            pending = notice
            if (running != null) return Alerts.update(context, notice)
            context.startForegroundService(Intent(context, AlertService::class.java))
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, AlertService::class.java))
        }

        fun wake(context: Context, cause: String) {
            Alerts.awake(context)
            Alerts.note(context, "wake $cause")
            Alerts.channel?.invokeMethod("poke", null)
        }

        private fun alarm(context: Context) = PendingIntent.getBroadcast(
            context, 0, Intent(context, WakeReceiver::class.java), PendingIntent.FLAG_IMMUTABLE,
        )

        /**
         * A sleeping phone stops the timers of the app. This alarm still fires, and it finds
         * a connection that died in silence.
         */
        fun schedule(context: Context) {
            context.getSystemService(AlarmManager::class.java).setAndAllowWhileIdle(
                AlarmManager.ELAPSED_REALTIME_WAKEUP,
                SystemClock.elapsedRealtime() + CHECK_MS,
                alarm(context),
            )
        }

        val alive get() = running != null
    }
}

class WakeReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (!AlertService.alive) return
        AlertService.schedule(context)
        AlertService.wake(context, "alarm")
    }
}

class ReplyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val target = Target.from(intent) ?: return
        val text = RemoteInput.getResultsFromIntent(intent)
            ?.getCharSequence(Alerts.TYPED)?.toString()?.trim().orEmpty()
        if (text.isEmpty()) return
        val request = "notice-${System.currentTimeMillis()}-${text.hashCode()}"
        val reply = Typed(request, target, text)
        Unsent.hold(context, reply)
        val channel = Alerts.channel
            ?: return Alerts.replied(context, request, context.getString(R.string.app_closed_reply))
        Alerts.sending(context, target)
        channel.invokeMethod("reply", reply.map())
    }
}

/** The person gives up a reply that did not arrive. */
class DiscardReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        Alerts.discard(context, intent.data?.schemeSpecificPart ?: return)
    }
}
