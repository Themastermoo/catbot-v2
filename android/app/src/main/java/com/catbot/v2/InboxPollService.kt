package com.catbot.v2

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.job.JobParameters
import android.app.job.JobService
import android.content.Context
import android.content.Intent
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors

/**
 * Periodic background check for open approval asks and unread Team Inbox items.
 */
class InboxPollService : JobService() {
    private val io = Executors.newSingleThreadExecutor()

    override fun onStartJob(params: JobParameters): Boolean {
        io.execute {
            try {
                checkHomeServer()
            } finally {
                jobFinished(params, false)
            }
        }
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean = true

    private fun checkHomeServer() {
        val prefs = getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)
        val url = prefs.getString(MainActivity.KEY_URL, "")?.trimEnd('/').orEmpty()
        val key = prefs.getString(MainActivity.KEY_TOKEN, "").orEmpty()
        if (url.isEmpty() || key.isEmpty()) return

        val asksCount = fetchCount("$url/rpc/v1/asks", key, "asks")
        val unreadInbox = fetchUnreadInbox("$url/rpc/v1/inbox", key)
        val total = asksCount + unreadInbox
        val last = prefs.getInt("last_alert_count", 0)
        prefs.edit().putInt("last_alert_count", total).apply()
        if (total <= 0 || total <= last) return

        val mgr = getSystemService(NotificationManager::class.java) ?: return
        val open = PendingIntent.getActivity(
            this,
            1,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val summary = buildString {
            if (asksCount > 0) append("$asksCount approval ask${if (asksCount == 1) "" else "s"}")
            if (asksCount > 0 && unreadInbox > 0) append(" · ")
            if (unreadInbox > 0) append("$unreadInbox unread inbox item${if (unreadInbox == 1) "" else "s"}")
        }
        val note = Notification.Builder(this, MainActivity.CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle("Catbot V2 needs your attention")
            .setContentText(summary)
            .setContentIntent(open)
            .setAutoCancel(true)
            .build()
        mgr.notify(8798, note)
    }

    private fun fetchJson(endpoint: String, key: String): JSONObject? {
        return try {
            val conn = (URL(endpoint).openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = 6000
                readTimeout = 6000
                setRequestProperty("Authorization", "Bearer $key")
            }
            if (conn.responseCode !in 200..299) return null
            JSONObject(conn.inputStream.bufferedReader().readText())
        } catch (_: Exception) {
            null
        }
    }

    private fun fetchCount(endpoint: String, key: String, field: String): Int {
        val json = fetchJson(endpoint, key) ?: return 0
        return json.optJSONArray(field)?.length() ?: 0
    }

    private fun fetchUnreadInbox(endpoint: String, key: String): Int {
        val json = fetchJson(endpoint, key) ?: return 0
        val arr = json.optJSONArray("items") ?: return 0
        var count = 0
        for (i in 0 until arr.length()) {
            if (!arr.optJSONObject(i)?.optBoolean("read", true)!!) count++
        }
        return count
    }
}
