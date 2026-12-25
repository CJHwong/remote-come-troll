package com.hoss.remote_come_troll_phone

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.ActivityNotFoundException
import android.os.Bundle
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

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // A debugger attached to the WebView could read the device token and
        // drive the authenticated session. A debug build stays open even so, which
        // is why a real phone needs the release build.
        WebView.setWebContentsDebuggingEnabled(false)
        window.addFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        // iroh resolves names through Android APIs. A standalone process has no
        // Java VM, so the pipe runs inside this app and receives both here.
        nativeInit(applicationContext)
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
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
                } else {
                    result.notImplemented()
                }
            }
    }

    companion object {
        private const val IMAGE_PICK = 4108

        init {
            System.loadLibrary("rc_troll_pipe")
        }
    }
}
