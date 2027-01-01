package com.hoss.remote_come_troll_phone

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.ActivityNotFoundException
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.webkit.WebView
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    private external fun nativeInit(context: Context)

    private var imageResult: MethodChannel.Result? = null

    // The system picker grants read access to selected items only. The web
    // composer compresses the resulting files on the phone before upload.
    private fun chooseImages(multiple: Boolean, result: MethodChannel.Result) {
        if (imageResult != null) {
            result.success(emptyList<String>())
            return
        }
        imageResult = result
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "image/*"
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple)
        }
        try {
            startActivityForResult(intent, IMAGE_PICK)
        } catch (_: ActivityNotFoundException) {
            imageResult = null
            result.success(emptyList<String>())
        }
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode != IMAGE_PICK) {
            super.onActivityResult(requestCode, resultCode, data)
            return
        }
        val result = imageResult ?: return
        imageResult = null
        val images = linkedSetOf<String>()
        if (resultCode == Activity.RESULT_OK && data != null) {
            data.data?.takeIf { it.scheme == "content" }?.let { images.add(it.toString()) }
            data.clipData?.let { clip ->
                for (i in 0 until minOf(4, clip.itemCount)) {
                    val uri = clip.getItemAt(i).uri ?: continue
                    if (uri.scheme == "content") images.add(uri.toString())
                }
            }
        }
        result.success(images.take(4))
    }

    /** The session of a tapped notification, until the Flutter side takes it. */
    private var tapped: Target? = null
    private var asking: MethodChannel.Result? = null

    private fun keepTapped(intent: Intent?) {
        // The recent apps list starts the app with its last intent. That is not a new tap.
        val old = Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY
        if (intent == null || intent.flags and old != 0) return
        tapped = Target.from(intent) ?: tapped
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        keepTapped(intent)
        Alerts.channel?.invokeMethod("opened", null)
    }

    /** Ask once. A person who said no finds the switch in the settings of the phone. */
    private fun allowed(result: MethodChannel.Result) {
        // Android 7 has no notification channels. The console works there without alerts.
        if (Build.VERSION.SDK_INT < 26) return result.success(false)
        val asked = getPreferences(MODE_PRIVATE)
        val permission = Manifest.permission.POST_NOTIFICATIONS
        if (Build.VERSION.SDK_INT < 33 || asked.getBoolean(permission, false) || asking != null ||
            checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
        ) {
            return result.success(settled())
        }
        asked.edit().putBoolean(permission, true).apply()
        asking = result
        requestPermissions(arrayOf(permission), NOTICE_PERMISSION)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int, permissions: Array<out String>, grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != NOTICE_PERMISSION) return
        asking?.success(settled())
        asking = null
    }

    private fun settled(): Boolean {
        val allowed = Alerts.allowed(this)
        if (allowed) askForBattery()
        return allowed
    }

    /** The page is an app surface, not a document. Keep pinch and text zoom off. */
    private fun disableWebViewZoom() {
        fun visit(view: View) {
            if (view is WebView) {
                view.settings.setSupportZoom(false)
                view.settings.setBuiltInZoomControls(false)
                view.settings.setDisplayZoomControls(false)
                view.settings.setTextZoom(100)
            } else if (view is ViewGroup) {
                for (index in 0 until view.childCount) visit(view.getChildAt(index))
            }
        }
        visit(window.decorView)
    }

    /**
     * Android stops the network of a sleeping app, and Samsung goes further. The app works
     * without this, but alerts then come late.
     */
    @SuppressLint("BatteryLife")
    private fun askForBattery() {
        val asked = getPreferences(MODE_PRIVATE)
        val power = getSystemService(PowerManager::class.java)
        if (asked.getBoolean(BATTERY, false) || power.isIgnoringBatteryOptimizations(packageName)) return
        asked.edit().putBoolean(BATTERY, true).apply()
        val request = Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS
        try {
            startActivity(Intent(request, Uri.parse("package:$packageName")))
        } catch (_: ActivityNotFoundException) {
            Alerts.note(this, "no battery settings on this phone")
        }
    }

    private fun answerAlerts(channel: MethodChannel) {
        channel.setMethodCallHandler { call, result ->
            val values = call.arguments as? Map<*, *> ?: emptyMap<Any, Any>()
            when (call.method) {
                "allowed" -> return@setMethodCallHandler allowed(result)
                "takeOpened" -> {
                    result.success(tapped?.map())
                    tapped = null
                    return@setMethodCallHandler
                }
                "live" -> showLive(values)
                "alert" -> Alerts.alert(this, values)
                "keep" -> Alerts.keep(this, (call.arguments as List<*>).map { "$it" }.toSet())
                "replied" -> Alerts.replied(this, "${values["request"]}", values["problem"] as String?)
                "unsent" -> {
                    val waiting = Unsent.waiting(this, "${call.arguments}")
                    return@setMethodCallHandler result.success(waiting.map { it.map() })
                }
                "discard" -> Alerts.discard(this, "${call.arguments}")
                "forget" -> Alerts.forget(this, "${call.arguments}")
                "awake" -> Alerts.awake(this)
                "note" -> Alerts.note(this, "${call.arguments}")
                "stop" -> stopAlerts()
                else -> return@setMethodCallHandler result.notImplemented()
            }
            result.success(null)
        }
    }

    private fun keepScreenOn(on: Boolean) {
        val flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        if (on) window.addFlags(flag) else window.clearFlags(flag)
    }

    private fun showLive(values: Map<*, *>) {
        val lines = (values["lines"] as? List<*>).orEmpty().map { "$it" }
        val notice = Alerts.live(this, "${values["title"]}", lines, "${values["computer"]}")
        AlertService.show(this, notice)
    }

    private fun stopAlerts() {
        AlertService.stop(this)
        Alerts.keep(this, emptySet())
    }

    override fun onDestroy() {
        // The Flutter side ends with this activity, and nothing reads the sessions then.
        Alerts.channel = null
        Unsent.underway().forEach { Alerts.replied(this, it, getString(R.string.app_closed_reply)) }
        AlertService.stop(this)
        super.onDestroy()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= 26) Alerts.createChannels(this)
        if (savedInstanceState == null) keepTapped(intent)
        // A debugger attached to the WebView could read the device token and
        // drive the authenticated session. A debug build stays open even so, which
        // is why a real phone needs the release build.
        WebView.setWebContentsDebuggingEnabled(false)
        // iroh resolves names through Android APIs. A standalone process has no
        // Java VM, so the pipe runs inside this app and receives both here.
        nativeInit(applicationContext)
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val alerts = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "remote_come_troll/alerts")
        answerAlerts(alerts)
        Alerts.channel = alerts
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "remote_come_troll/native")
            .setMethodCallHandler { call, result ->
                if (call.method == "nativeLibraryDir") {
                    result.success(applicationInfo.nativeLibraryDir)
                } else if (call.method == "chooseImages") {
                    chooseImages(call.arguments == true, result)
                } else if (call.method == "leave") {
                    // Like Home: the page and its connection stay ready behind the launcher.
                    moveTaskToBack(true)
                    result.success(null)
                } else if (call.method == "keepScreenOn") {
                    keepScreenOn(call.arguments == true)
                    result.success(null)
                } else if (call.method == "disableZoom") {
                    disableWebViewZoom()
                    result.success(null)
                } else {
                    result.notImplemented()
                }
            }
    }

    companion object {
        private const val IMAGE_PICK = 4108
        private const val NOTICE_PERMISSION = 4109
        private const val BATTERY = "battery"

        init {
            System.loadLibrary("rc_troll_pipe")
        }
    }
}
