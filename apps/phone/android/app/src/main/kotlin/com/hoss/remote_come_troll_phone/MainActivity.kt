package com.hoss.remote_come_troll_phone

import android.os.Bundle
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import org.json.JSONObject

class MainActivity : FlutterActivity() {
    private var tailcat: Process? = null
    private var drain: Thread? = null
    private external fun nativeInit(context: android.content.Context)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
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
                } else {
                    result.notImplemented()
                }
            }
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "remote_come_troll/tailcat")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "start" -> {
                        val addr = call.argument<String>("addr")
                        val port = call.argument<Int>("port")
                        if (addr.isNullOrBlank() || port == null) {
                            result.error("bad-args", "addr and port are required", null)
                        } else {
                            result.success(startForward(addr, port))
                        }
                    }
                    "stop" -> {
                        stopForward()
                        result.success(null)
                    }
                    "deviceKey" -> Thread {
                        try {
                            val identity = clientIdentity()
                            val publicKey = JSONObject(identity.readText())
                                .getJSONObject("Public").getString("ServerPublic")
                            runOnUiThread { result.success(publicKey) }
                        } catch (_: Exception) {
                            runOnUiThread {
                                result.error("identity", "Could not get the device public key.", null)
                            }
                        }
                    }.start()
                    else -> result.notImplemented()
                }
            }
    }

    private fun binary() = File(applicationInfo.nativeLibraryDir, "libtailcat.so")

    private fun tailcatCommand(vararg args: String) =
        ProcessBuilder(listOf(binary().absolutePath) + args).apply {
            // Android app processes have no HOME. Tailcat resolves its config even for an explicit key.
            environment()["XDG_CONFIG_HOME"] = filesDir.absolutePath
            redirectErrorStream(true)
        }

    @Synchronized
    private fun clientIdentity(): File {
        val identity = File(filesDir, "client.private.json")
        if (!identity.isFile) {
            val command = tailcatCommand("genkey", "--client", "--key", identity.absolutePath).start()
            command.inputStream.use { it.readBytes() }
            check(command.waitFor() == 0 && identity.isFile) { "Could not create the device key." }
        }
        return identity
    }

    private fun startForward(addr: String, port: Int): Boolean {
        stopForward()
        val binary = binary()
        if (!binary.exists()) return false
        return try {
            val process = tailcatCommand(
                "forward",
                "--key", clientIdentity().absolutePath,
                addr,
                port.toString(),
            ).start()
            tailcat = process
            drain = Thread {
                try {
                    process.inputStream.bufferedReader().useLines { lines ->
                        lines.forEach { }
                    }
                } catch (_: Exception) {
                    // The process ended; the port check in the app reports it.
                }
            }.also { it.start() }
            true
        } catch (_: Exception) {
            tailcat = null
            false
        }
    }

    private fun stopForward() {
        drain?.interrupt()
        drain = null
        tailcat?.destroy()
        tailcat = null
    }

    override fun onDestroy() {
        stopForward()
        super.onDestroy()
    }

    companion object {
        init {
            System.loadLibrary("rc_troll_pipe")
        }
    }
}
