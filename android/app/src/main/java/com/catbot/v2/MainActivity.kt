package com.catbot.v2

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobScheduler
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.webkit.DownloadListener
import android.webkit.JavascriptInterface
import android.webkit.PermissionRequest
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.io.OutputStreamWriter
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors

/**
 * Lightweight Android companion shell for Catbot V2.
 *
 * Keeps pairing credentials in app-private SharedPreferences, renders Catbot V2's mobile web UI
 * inside a full-screen WebView, forwards microphone permissions for Live Voice Chat, supports
 * file attachments, wires the hardware back button, and schedules periodic inbox/approval checks.
 */
class MainActivity : Activity() {
    companion object {
        const val PREFS = "catbot_v2_companion"
        const val KEY_URL = "server_url"
        const val KEY_TOKEN = "device_key"
        const val CHANNEL_ID = "catbot_v2_alerts"
        private const val REQ_PERMS = 401
        private const val REQ_FILE = 402
        private const val POLL_JOB_ID = 8798
    }

    private lateinit var root: FrameLayout
    private var webView: WebView? = null
    private var fileCallback: ValueCallback<Array<Uri>>? = null
    private var pendingMicRequest: PermissionRequest? = null
    private val io = Executors.newSingleThreadExecutor()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ensureNotificationChannel()
        requestStartupPermissions()

        root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#090d14"))
        }
        setContentView(root)
        applySystemBarsAndInsets()

        val savedUrl = prefs().getString(KEY_URL, "")?.trim().orEmpty()
        if (savedUrl.isEmpty()) {
            showConnectScreen()
        } else {
            openWorkspace(savedUrl)
            scheduleBackgroundPolling()
        }
    }

    private fun prefs() = getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    private fun applySystemBarsAndInsets() {
        if (Build.VERSION.SDK_INT >= 30) {
            window.insetsController?.setSystemBarsAppearance(
                0,
                WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                    WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
            )
            root.setOnApplyWindowInsetsListener { v, insets ->
                val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime())
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
                WindowInsets.CONSUMED
            }
            root.requestApplyInsets()
        }
    }

    private fun ensureNotificationChannel() {
        val mgr = getSystemService(NotificationManager::class.java) ?: return
        if (mgr.getNotificationChannel(CHANNEL_ID) == null) {
            val ch = NotificationChannel(
                CHANNEL_ID,
                "Catbot V2 Alerts",
                NotificationManager.IMPORTANCE_HIGH
            ).apply {
                description = "Bot replies, approval asks, and Team Inbox alerts."
            }
            mgr.createNotificationChannel(ch)
        }
    }

    private fun requestStartupPermissions() {
        val wanted = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            wanted.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (wanted.isNotEmpty()) {
            requestPermissions(wanted.toTypedArray(), REQ_PERMS)
        }
    }

    private fun scheduleBackgroundPolling() {
        val scheduler = getSystemService(JobScheduler::class.java) ?: return
        val job = JobInfo.Builder(POLL_JOB_ID, ComponentName(this, InboxPollService::class.java))
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
            .setPeriodic(15L * 60L * 1000L)
            .setPersisted(true)
            .build()
        scheduler.schedule(job)
    }

    private fun showConnectScreen(errorMsg: String = "") {
        webView?.destroy()
        webView = null
        root.removeAllViews()

        val dp = resources.displayMetrics.density
        val pad = (24 * dp).toInt()
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, (48 * dp).toInt(), pad, pad)
        }

        val title = TextView(this).apply {
            text = "Catbot V2"
            textSize = 26f
            setTextColor(Color.parseColor("#e6edf7"))
        }
        val subtitle = TextView(this).apply {
            text = "Connect to your home Catbot V2 Remote Door (Tailscale Funnel or LAN). Leave Pairing Code blank if already paired."
            textSize = 14f
            setTextColor(Color.parseColor("#9aa9bf"))
            setPadding(0, (8 * dp).toInt(), 0, (20 * dp).toInt())
        }

        fun makeInput(hintText: String, initial: String): EditText = EditText(this).apply {
            hint = hintText
            setText(initial)
            setTextColor(Color.parseColor("#e6edf7"))
            setHintTextColor(Color.parseColor("#6b7c95"))
            setPadding((14 * dp).toInt(), (12 * dp).toInt(), (14 * dp).toInt(), (12 * dp).toInt())
            background = GradientDrawable().apply {
                setColor(Color.parseColor("#111927"))
                setStroke((1 * dp).toInt(), Color.parseColor("#25344d"))
                cornerRadius = 10 * dp
            }
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = (12 * dp).toInt() }
        }

        val urlInput = makeInput(
            "https://your-pc.tailnet.ts.net",
            prefs().getString(KEY_URL, "") ?: ""
        )
        val codeInput = makeInput("Pairing code (XXXX-XXXX, optional)", "")
        val nameInput = makeInput("Device name", Build.MODEL ?: "Android Phone")

        val status = TextView(this).apply {
            text = errorMsg
            textSize = 13f
            setTextColor(Color.parseColor("#f59e0b"))
            setPadding(0, (4 * dp).toInt(), 0, (12 * dp).toInt())
        }

        val connectBtn = Button(this).apply {
            text = "Connect & Open Catbot V2"
            setTextColor(Color.parseColor("#061317"))
            background = GradientDrawable().apply {
                setColor(Color.parseColor("#2dd4bf"))
                cornerRadius = 10 * dp
            }
            setOnClickListener {
                val rawUrl = urlInput.text.toString().trim().trimEnd('/')
                val code = codeInput.text.toString().trim().uppercase()
                val devName = nameInput.text.toString().trim().ifEmpty { "Android Phone" }
                if (!rawUrl.startsWith("http://") && !rawUrl.startsWith("https://")) {
                    status.text = "Enter a full https:// or http:// server address."
                    return@setOnClickListener
                }
                isEnabled = false
                status.text = "Checking server…"
                io.execute {
                    val result = connectOrPair(rawUrl, code, devName)
                    runOnUiThread {
                        isEnabled = true
                        if (result.first) {
                            prefs().edit().putString(KEY_URL, rawUrl).apply()
                            scheduleBackgroundPolling()
                            openWorkspace(rawUrl)
                        } else {
                            status.text = result.second
                        }
                    }
                }
            }
        }

        box.addView(title)
        box.addView(subtitle)
        box.addView(urlInput)
        box.addView(codeInput)
        box.addView(nameInput)
        box.addView(status)
        box.addView(connectBtn)

        val scroll = ScrollView(this).apply { addView(box) }
        root.addView(scroll)
    }

    private fun connectOrPair(baseUrl: String, code: String, deviceName: String): Pair<Boolean, String> {
        return try {
            if (code.isNotEmpty()) {
                val conn = (URL("$baseUrl/rpc/v1/devices/pair").openConnection() as HttpURLConnection).apply {
                    requestMethod = "POST"
                    connectTimeout = 8000
                    readTimeout = 8000
                    doOutput = true
                    setRequestProperty("Content-Type", "application/json")
                }
                val payload = JSONObject().put("code", code).put("name", deviceName).toString()
                OutputStreamWriter(conn.outputStream).use { it.write(payload) }
                val status = conn.responseCode
                val body = (if (status in 200..299) conn.inputStream else conn.errorStream)
                    ?.bufferedReader()?.readText().orEmpty()
                if (status !in 200..299) {
                    return Pair(false, "Pairing failed ($status): $body")
                }
                val key = JSONObject(body).optString("key", "")
                if (key.isEmpty()) return Pair(false, "Server did not return a device key.")
                prefs().edit().putString(KEY_TOKEN, key).apply()
                Pair(true, "Paired")
            } else {
                val conn = (URL("$baseUrl/remote/health").openConnection() as HttpURLConnection).apply {
                    requestMethod = "GET"
                    connectTimeout = 6000
                    readTimeout = 6000
                }
                val ok = conn.responseCode in 200..299
                if (ok) Pair(true, "Connected") else Pair(false, "Server answered HTTP ${conn.responseCode}.")
            }
        } catch (e: Exception) {
            Pair(false, "Could not reach server: ${e.message}")
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun openWorkspace(baseUrl: String) {
        root.removeAllViews()
        val wv = WebView(this).apply {
            setBackgroundColor(Color.parseColor("#090d14"))
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.mediaPlaybackRequiresUserGesture = false
            settings.allowFileAccess = false
            settings.cacheMode = WebSettings.LOAD_DEFAULT
            addJavascriptInterface(AndroidBridge(), "CatbotAndroid")

            webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                    val target = request.url.toString()
                    if (target.startsWith(baseUrl)) return false
                    startActivity(Intent(Intent.ACTION_VIEW, request.url))
                    return true
                }

                override fun onReceivedError(
                    view: WebView,
                    request: WebResourceRequest,
                    error: WebResourceError
                ) {
                    if (request.isForMainFrame) {
                        val desc = error.description?.toString().orEmpty()
                        showConnectScreen("Could not reach $baseUrl ($desc). Check Tailscale or LAN and try again.")
                    }
                }
            }

            setDownloadListener(DownloadListener { url, _, _, _, _ ->
                try {
                    startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
                } catch (_: Exception) {
                }
            })

            webChromeClient = object : WebChromeClient() {
                override fun onPermissionRequest(request: PermissionRequest) {
                    val audio = request.resources.contains(PermissionRequest.RESOURCE_AUDIO_CAPTURE)
                    if (!audio) {
                        request.deny()
                        return
                    }
                    if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                        request.grant(arrayOf(PermissionRequest.RESOURCE_AUDIO_CAPTURE))
                    } else {
                        pendingMicRequest = request
                        requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQ_PERMS)
                    }
                }

                override fun onShowFileChooser(
                    view: WebView,
                    callback: ValueCallback<Array<Uri>>,
                    params: FileChooserParams
                ): Boolean {
                    fileCallback?.onReceiveValue(null)
                    fileCallback = callback
                    val intent = params.createIntent()
                    return try {
                        startActivityForResult(intent, REQ_FILE)
                        true
                    } catch (_: Exception) {
                        fileCallback = null
                        false
                    }
                }
            }
        }
        webView = wv
        root.addView(
            wv,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        )
        wv.loadUrl("$baseUrl/?mobile=1")
    }

    @Deprecated("Handled via Activity result for minimal zero-dependency shell")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_FILE) {
            val res: Array<Uri>? = if (resultCode == RESULT_OK && data != null) {
                val clip = data.clipData
                when {
                    clip != null && clip.itemCount > 0 -> Array(clip.itemCount) { i -> clip.getItemAt(i).uri }
                    data.data != null -> arrayOf(data.data!!)
                    else -> null
                }
            } else {
                null
            }
            fileCallback?.onReceiveValue(res)
            fileCallback = null
        }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        val req = pendingMicRequest ?: return
        pendingMicRequest = null
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            req.grant(arrayOf(PermissionRequest.RESOURCE_AUDIO_CAPTURE))
        } else {
            req.deny()
        }
    }

    @Deprecated("Android back handling wired to Catbot V2 mobile router")
    override fun onBackPressed() {
        val wv = webView
        if (wv == null) {
            super.onBackPressed()
            return
        }
        wv.evaluateJavascript("(window.__catbotBack ? window.__catbotBack() : false)") { res ->
            if (res != "true") {
                if (wv.canGoBack()) wv.goBack() else super.onBackPressed()
            }
        }
    }

    inner class AndroidBridge {
        @JavascriptInterface
        fun getDeviceKey(): String = prefs().getString(KEY_TOKEN, "") ?: ""

        @JavascriptInterface
        fun getServerUrl(): String = prefs().getString(KEY_URL, "") ?: ""

        @JavascriptInterface
        fun saveSession(url: String, key: String) {
            prefs().edit()
                .putString(KEY_URL, url.trimEnd('/'))
                .putString(KEY_TOKEN, key)
                .apply()
            scheduleBackgroundPolling()
        }

        @JavascriptInterface
        fun openServerPicker() {
            runOnUiThread { showConnectScreen() }
        }

        @JavascriptInterface
        fun notify(title: String, body: String) {
            val mgr = getSystemService(NotificationManager::class.java) ?: return
            val open = PendingIntent.getActivity(
                this@MainActivity,
                0,
                Intent(this@MainActivity, MainActivity::class.java),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
            )
            val note = Notification.Builder(this@MainActivity, CHANNEL_ID)
                .setSmallIcon(android.R.drawable.ic_dialog_info)
                .setContentTitle(title)
                .setContentText(body)
                .setContentIntent(open)
                .setAutoCancel(true)
                .build()
            mgr.notify((System.currentTimeMillis() % 100000).toInt(), note)
        }
    }
}
