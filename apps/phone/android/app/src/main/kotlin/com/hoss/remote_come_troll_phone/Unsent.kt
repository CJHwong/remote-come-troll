package com.hoss.remote_come_troll_phone

import android.content.Context
import org.json.JSONObject

/** A reply that was typed in a notification. */
class Typed(val request: String, val target: Target, val text: String) {
    fun map() = target.map() + mapOf("request" to request, "text" to text)
}

/**
 * The typed replies, in the private files of the app, from the moment they are typed until
 * they arrive, reach the message box, or are discarded. The text never goes to a log.
 */
object Unsent {
    /** On their way now. A copy of these in the message box could be sent twice. */
    private val sending = mutableSetOf<String>()

    private fun files(context: Context) =
        context.getSharedPreferences("unsent_replies", Context.MODE_PRIVATE)

    fun hold(context: Context, reply: Typed) {
        sending += reply.request
        files(context).edit().putString(reply.request, JSONObject(reply.map()).toString()).apply()
    }

    private fun read(request: String, saved: String): Typed {
        val values = JSONObject(saved)
        val fields = values.keys().asSequence().associateWith { values.getString(it) }
        return Typed(request, Target.of(fields), fields["text"].orEmpty())
    }

    /** The reply is no longer on its way. Null when its computer was removed meanwhile. */
    fun settle(context: Context, request: String): Typed? {
        sending -= request
        return files(context).getString(request, null)?.let { read(request, it) }
    }

    fun underway() = sending.toList()

    private fun all(context: Context, endpoint: String) =
        files(context).all.map { (request, saved) -> read(request, "$saved") }
            .filter { it.target.endpoint == endpoint }

    /** What waits for the message boxes of one computer, the oldest first. */
    fun waiting(context: Context, endpoint: String) =
        all(context, endpoint).filter { it.request !in sending }.sortedBy { it.request }

    fun remove(context: Context, request: String) =
        files(context).edit().remove(request).apply()

    fun forget(context: Context, endpoint: String) =
        all(context, endpoint).map { it.request }.onEach { remove(context, it) }
}
