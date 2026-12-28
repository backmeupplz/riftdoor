package com.riftdoor

import android.content.Context
import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors

/** include/riftdoor.h, through src/main/jni/riftdoor.c. Everything that takes a tunnel is for the main thread. */
object Native {
    init { System.loadLibrary("riftdoor") }

    @JvmStatic external fun call(dir: ByteArray, command: ByteArray): ByteArray
    @JvmStatic external fun start(dir: ByteArray, app: Tunnel): Long
    @JvmStatic external fun changed(tunnel: Long)
    @JvmStatic external fun moved(tunnel: Long, resolvers: ByteArray)
    @JvmStatic external fun stop(tunnel: Long)
}

/** The account and its keys, where no backup and no move to another phone takes them. */
fun Context.account() = File(noBackupFilesDir, "account").path.toByteArray()

/** What the app knows, for as long as its process lives. Only the main thread touches it. */
object Rift {
    val main = Handler(Looper.getMainLooper())
    private val work = Executors.newSingleThreadExecutor()

    /** The library's last answer to "status". */
    var status: JSONObject? = null
        private set

    private var pending = 0

    /** Something that may take the network is under way. */
    val busy get() = pending > 0

    /** The screen, while there is one. */
    var watcher: (() -> Unit)? = null

    /** Has the library do something, and hands `then` its answer. */
    fun ask(c: Context, command: JSONObject, then: (JSONObject) -> Unit = {}) {
        pending++
        run(c, command) { answer ->
            pending--
            Tunnel.running?.changed()
            then(answer)
            watcher?.invoke()
            look(c)
        }
        watcher?.invoke()
    }

    /** Reads how things are, and leaves the screen alone if that's how they were. */
    fun look(c: Context) = run(c, JSONObject().put("do", "status")) {
        val new = it.optJSONObject("ok") ?: return@run
        if (new.toString() == status?.toString()) return@run
        status = new
        watcher?.invoke()
    }

    private fun run(c: Context, command: JSONObject, then: (JSONObject) -> Unit) {
        val dir = c.applicationContext.account()
        work.execute {
            val answer = JSONObject(String(Native.call(dir, command.toString().toByteArray())))
            main.post { then(answer) }
        }
    }
}

/** What JSON has for a missing string is null, and what Android makes of that is "null". */
fun JSONObject.text(name: String): String? = if (isNull(name)) null else optString(name)
