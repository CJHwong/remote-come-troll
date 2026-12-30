package com.hoss.remote_come_troll_phone

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.time.LocalDateTime
import java.time.temporal.ChronoUnit

/** The session behind a notification, as it travels through intents. */
class Target(private val values: Map<String, String>) {
    val id get() = values["id"].orEmpty()
    val host get() = values["host"].orEmpty()
    val title get() = values["title"].orEmpty()
    val tag get() = "$host/$id"

    fun map() = values

    fun into(intent: Intent) = intent.apply {
        // Two pending intents are the same to Android unless their data differ.
        data = Uri.fromParts("session", tag, null)
        FIELDS.forEach { putExtra(it, values[it].orEmpty()) }
    }

    companion object {
        private val FIELDS = listOf("id", "host", "paneId", "title")

        fun of(values: Map<*, *>) = Target(FIELDS.associateWith { values[it] as? String ?: "" })

        fun from(intent: Intent?): Target? {
            if (intent?.data?.scheme != "session") return null
            return Target(FIELDS.associateWith { intent.getStringExtra(it).orEmpty() })
        }
    }
}

/** Everything the app shows in the notification list. */
object Alerts {
    const val LIVE = 1
    private const val ALERT = 2
    private const val UNSENT = "unsent"
    const val TYPED = "text"

    /** Where a tap, a reply or a wake goes. Null while no console is open. */
    var channel: MethodChannel? = null

    private fun manager(context: Context) =
        context.getSystemService(NotificationManager::class.java)

    fun allowed(context: Context) = manager(context).areNotificationsEnabled()

    /** One channel for each kind, so a person can mute one of them in the settings. */
    fun createChannels(context: Context) {
        val loud = NotificationManager.IMPORTANCE_HIGH
        manager(context).createNotificationChannels(
            listOf(
                NotificationChannel("live", context.getString(R.string.channel_live), NotificationManager.IMPORTANCE_LOW)
                    .apply { setShowBadge(false) },
                NotificationChannel("needs", context.getString(R.string.channel_needs), loud),
                NotificationChannel("failed", context.getString(R.string.channel_failed), loud),
                NotificationChannel("finished", context.getString(R.string.channel_finished), loud),
            ),
        )
    }

    private fun base(context: Context, channel: String, title: String) =
        Notification.Builder(context, channel)
            .setSmallIcon(R.drawable.ic_notice)
            .setColor(context.getColor(R.color.notice))
            .setContentTitle(title)

    /** Session names and states only, so the lock screen may show it. */
    fun live(context: Context, title: String, lines: List<String>, computer: String): Notification {
        val style = Notification.InboxStyle()
        lines.take(6).forEach { style.addLine(it) }
        if (lines.size > 6) style.addLine(context.getString(R.string.more, lines.size - 6))
        val open = Intent(context, MainActivity::class.java)
        return base(context, "live", title)
            .setContentText(lines.firstOrNull() ?: computer)
            .setStyle(if (lines.isEmpty()) null else style)
            .setSubText(computer)
            .setContentIntent(
                PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE),
            )
            .setOngoing(true)
            // Android puts loose notifications of one app together and hides their buttons.
            // A group of its own keeps this one out of the way of the alerts.
            .setGroup("live")
            .setOnlyAlertOnce(true)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setForegroundServiceBehavior31()
            .build()
    }

    private fun Notification.Builder.setForegroundServiceBehavior31() = apply {
        if (Build.VERSION.SDK_INT >= 31) {
            setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
    }

    fun update(context: Context, notification: Notification) =
        manager(context).notify(LIVE, notification)

    fun alert(context: Context, values: Map<*, *>) {
        val target = Target.of(values)
        val kind = values["kind"] as? String ?: "finished"
        val notice = base(context, kind, target.title)
            .setContentText(values["state"] as? String)
            .setSubText(values["computer"] as? String)
            .setContentIntent(open(context, target))
            .setAutoCancel(true)
            .setGroup(target.tag)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
        if (kind == "finished") reply(context, target)?.let { notice.addAction(it) }
        manager(context).notify(target.tag, ALERT, notice.build())
    }

    private fun open(context: Context, target: Target) = PendingIntent.getActivity(
        context, 0, target.into(Intent(context, MainActivity::class.java)),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    /**
     * A reply runs an agent on the computer, so the phone must be unlocked. Android
     * can only promise that from version 12. Older phones get no reply field.
     */
    private fun reply(context: Context, target: Target): Notification.Action? {
        if (Build.VERSION.SDK_INT < 31) return null
        val intent = PendingIntent.getBroadcast(
            context, 0, target.into(Intent(context, ReplyReceiver::class.java)),
            PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val icon = Icon.createWithResource(context, R.drawable.ic_notice)
        return Notification.Action.Builder(icon, context.getString(R.string.action_reply), intent)
            .addRemoteInput(RemoteInput.Builder(TYPED).setLabel(context.getString(R.string.reply_to, target.title)).build())
            .setAuthenticationRequired(true)
            .build()
    }

    /** The quiet steps of a reply. Its own channel would make a sound for each of them. */
    private fun progress(context: Context, target: Target, state: String) =
        base(context, "live", target.title)
            .setContentText(state)
            .setOnlyAlertOnce(true)
            .setGroup(target.tag)
            .setContentIntent(open(context, target))
            .setAutoCancel(true)

    fun sending(context: Context, target: Target) =
        manager(context).notify(target.tag, ALERT, progress(context, target, context.getString(R.string.sending_reply)).build())

    /** Android keeps showing an entry that got a reply, so its last words must be true. */
    private fun sent(context: Context, target: Target) {
        val notice = progress(context, target, context.getString(R.string.reply_sent)).setTimeoutAfter(4000)
        manager(context).notify(target.tag, ALERT, notice.build())
    }

    /** A null problem means that the reply arrived. */
    fun replied(context: Context, target: Target, text: String, problem: String?) {
        if (problem == null) return sent(context, target)
        val notice = base(context, "failed", target.title)
            .setContentText(context.getString(R.string.reply_unconfirmed, problem))
            .setStyle(Notification.BigTextStyle().bigText(context.getString(R.string.reply_body, problem, text)))
            .setContentIntent(open(context, target))
            .setAutoCancel(true)
            .setGroup(target.tag)
            .addExtras(Bundle().apply { putBoolean(UNSENT, true) })
            // It holds the typed text, so it waits until the phone is unlocked.
            .setVisibility(Notification.VISIBILITY_SECRET)
        reply(context, target)?.let { notice.addAction(it) }
        manager(context).notify(target.tag, ALERT, notice.build())
    }

    /**
     * Remove each session notification that is not in [unread]. One that holds a reply
     * that did not arrive stays, because it has the only copy of the text.
     */
    fun keep(context: Context, unread: Set<String>) {
        manager(context).activeNotifications
            .filter { it.id == ALERT && it.tag !in unread }
            .filterNot { it.notification.extras.getBoolean(UNSENT) }
            .forEach { manager(context).cancel(it.tag, ALERT) }
    }

    /** Keep the processor on long enough to notice a dead connection and make a new one. */
    fun awake(context: Context) {
        context.getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "remotecometroll:reconnect")
            .acquire(20_000)
    }

    /** The trial log: when, which kind, how late, and the battery. No title and no text. */
    fun note(context: Context, line: String) {
        val folder = context.getExternalFilesDir(null) ?: return
        val file = File(folder, "alerts.log")
        if (file.length() > 1_000_000) file.renameTo(File(folder, "alerts.old.log"))
        val battery = context.getSystemService(BatteryManager::class.java)
            .getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
        val time = LocalDateTime.now().truncatedTo(ChronoUnit.SECONDS)
        file.appendText("$time battery=$battery% $line\n")
    }
}
