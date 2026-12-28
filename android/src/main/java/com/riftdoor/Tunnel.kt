package com.riftdoor

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.VpnService
import android.os.Build
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.system.OsConstants
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/** Runs the library's tunnel, as Android's VPN. It is in the foreground so that it can also wait for a network. */
class Tunnel : VpnService() {
    private var tunnel = 0L
    private var since = 0L
    private var network: Any? = null

    /** The interface, which stays while the library is started again: what goes into it then goes nowhere. */
    private var held: ParcelFileDescriptor? = null

    /** Whether that is all traffic. */
    var holding = false
        private set

    /** Another app is the phone's VPN now, so asking for the permission again would throw that one out. */
    private var refused = false

    /** The network changed. The app is outside its own tunnel, so its default network is the one underneath. */
    private val networks = object : ConnectivityManager.NetworkCallback() {
        override fun onLinkPropertiesChanged(n: Network, link: LinkProperties) {
            val now = Triple(n, link.dnsServers, link.linkAddresses.map { it.address })
            if (now == network) return
            network = now
            Native.moved(tunnel, link.dnsServers.joinToString(" ") { it.hostAddress.orEmpty() }.toByteArray())
        }
    }

    /** The phone may have slept, and the library looks at how long when it's told that something changed. */
    private val awake = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) = changed()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, id: Int): Int {
        startForeground(1, notification(getString(R.string.running), true))
        if (intent?.action == OFF) off() else {
            ended = ""
            on()
        }
        return if (running == null) START_NOT_STICKY else START_STICKY
    }

    private fun on() {
        if (tunnel != 0L) return
        since = SystemClock.elapsedRealtime()
        refused = false
        running = this
        wanted(this, true)
        startService(Intent(this, Keeper::class.java))
        getSystemService(NotificationManager::class.java).cancel(2)
        tunnel = Native.start(account(), this)
        if (tunnel == 0L) return failed(getString(R.string.no_thread))
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(networks, Rift.main)
        registerReceiver(awake, IntentFilter(Intent.ACTION_SCREEN_ON))
        if (ended.isNotEmpty()) Rift.main.postAtTime(::well, this, SystemClock.uptimeMillis() + 60_000)
        Rift.watcher?.invoke()
    }

    private fun end() {
        if (tunnel != 0L) {
            unregisterReceiver(awake)
            getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(networks)
            Native.stop(tunnel)
            tunnel = 0L
            network = null
        }
        Rift.main.removeCallbacksAndMessages(this) // what this tunnel said last, or the next try
    }

    /** The last failure is history. */
    private fun well() {
        ended = ""
        getSystemService(NotificationManager::class.java).notify(1, notification(getString(R.string.running), true))
        Rift.watcher?.invoke()
    }

    private fun close() {
        end()
        running = null
        held?.close()
        held = null
        holding = false
    }

    /** The system holds on to a VPN's service until its interface is gone, so that has to go before the service. */
    private fun off() {
        close()
        ended = ""
        wanted(this, false)
        stopService(Intent(this, Keeper::class.java))
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
        Rift.watcher?.invoke()
    }

    private fun ended(why: String) {
        off()
        ended = why
        Rift.watcher?.invoke()
        getSystemService(NotificationManager::class.java).notify(2, notification(getString(R.string.ended, why), false))
    }

    /** Tries again if traffic would otherwise get around an exit, or if it worked for a while. */
    private fun failed(why: String) {
        end()
        if (!File(String(account()), "state.json").exists()) return off() // logged out, or the account is gone
        val now = JSONObject(String(Native.call(account(), """{"do": "status"}""".toByteArray()))).optJSONObject("ok")
        val exit = now?.text("email") == null || now.text("exit") != null // if it can't be read, there may be one
        val worked = SystemClock.elapsedRealtime() - since > 60_000
        if (!(exit || worked) || refused || prepare(this) != null) return ended(why)
        ended = why
        getSystemService(NotificationManager::class.java).notify(1, notification(getString(R.string.ended, why), true))
        Rift.main.postAtTime(::on, this, SystemClock.uptimeMillis() + if (exit) 5000 else 0)
        Rift.watcher?.invoke()
    }

    fun changed() {
        if (tunnel != 0L) Native.changed(tunnel)
    }

    /** Sets the interface up as the library says, on its thread. riftdoor.h has the details. */
    @Suppress("unused")
    fun configure(settings: ByteArray): Int = try {
        val s = JSONObject(String(settings))
        val b = Builder().setSession(getString(R.string.app_name)).setMtu(s.getInt("mtu")).setConfigureIntent(open(this))
        strings(s, "addresses").forEach { b.addAddress(it.substringBefore('/'), it.substringAfter('/').toInt()) }
        strings(s, "routes").forEach { b.addRoute(it.substringBefore('/'), it.substringAfter('/').toInt()) }
        strings(s, "dns").forEach { b.addDnsServer(it) }
        if (strings(s, "routes").none { ':' in it }) b.allowFamily(OsConstants.AF_INET6)
        b.addDisallowedApplication(packageName)
        if (Build.VERSION.SDK_INT >= 29) b.setMetered(false) // as metered as the network underneath
        b.establish()?.let { new ->
            held?.close()
            held = new
            holding = "0.0.0.0/0" in strings(s, "routes")
            new.dup().detachFd()
        } ?: run { refused = true; -1 }
    } catch (e: Exception) {
        Log.e("Riftdoor", "setting the interface up", e)
        -1
    }

    private fun strings(s: JSONObject, name: String): List<String> = s.getJSONArray(name).let { a: JSONArray -> List(a.length(), a::getString) }

    /** The tunnel ended by itself, says the library, on its thread. */
    @Suppress("unused")
    fun stopped(why: ByteArray): Int {
        Rift.main.postAtTime({ failed(String(why)) }, this, SystemClock.uptimeMillis())
        return 0
    }

    /** Another app is the phone's VPN now, or the system's settings turned this one off. */
    override fun onRevoke() {
        Rift.main.post { off() }
    }

    override fun onDestroy() {
        close()
        super.onDestroy()
    }

    private fun notification(text: String, running: Boolean): Notification {
        val channel = if (running) "running" else "ended"
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(
                channel,
                getString(if (running) R.string.channel_running else R.string.channel_ended),
                if (running) NotificationManager.IMPORTANCE_LOW else NotificationManager.IMPORTANCE_DEFAULT,
            )
        )
        val b = Notification.Builder(this, channel).setSmallIcon(R.drawable.ic_door).setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text)).setContentIntent(open(this)).setOngoing(running).setAutoCancel(!running)
        if (running && !alwaysOn()) {
            val off = PendingIntent.getService(this, 1, Intent(this, Tunnel::class.java).setAction(OFF), PendingIntent.FLAG_IMMUTABLE)
            b.addAction(Notification.Action.Builder(null, getString(R.string.turn_off), off).build())
        }
        return b.build()
    }

    /** The system keeps it on, and would only start it again. */
    fun alwaysOn() = Build.VERSION.SDK_INT >= 29 && isAlwaysOn

    companion object {
        private const val OFF = "off"

        var running: Tunnel? = null
            private set

        /** Why it last ended by itself. */
        var ended = ""
            private set

        /** Needs the system's permission, which `prepare` asks for. */
        fun start(c: Context) {
            c.startForegroundService(Intent(c, Tunnel::class.java))
        }

        fun stop(c: Context) {
            if (running != null) c.startService(Intent(c, Tunnel::class.java).setAction(OFF))
        }

        private fun open(c: Context) =
            PendingIntent.getActivity(c, 0, Intent(c, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

        private fun settings(c: Context) = c.getSharedPreferences("app", Context.MODE_PRIVATE)

        /** On again, if it was on when the process ended, and no other VPN is seen to have come since: `prepare` would throw it out. */
        fun resume(c: Context) {
            if (running != null || !settings(c).getBoolean("on", false)) return
            val networks = c.getSystemService(ConnectivityManager::class.java)
            // Never what's left of our own, which this app is outside of. Nor one for some apps only: that one does get thrown out.
            if (networks.getNetworkCapabilities(networks.activeNetwork)?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true) {
                wanted(c, false)
                c.stopService(Intent(c, Keeper::class.java))
            } else if (prepare(c) == null) start(c)
        }

        private fun wanted(c: Context, on: Boolean) = settings(c).edit().putBoolean("on", on).apply()
    }
}

/** The phone started, or the app was updated. */
class Restart : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        if (i.action == Intent.ACTION_BOOT_COMPLETED || i.action == Intent.ACTION_MY_PACKAGE_REPLACED) Tunnel.resume(c)
    }
}

/**
 * Brings the tunnel back when the system has killed the app. It would do that for a VPN's own service too, but forgets to
 * once the interface is gone before it has seen the process die.
 */
class Keeper : Service() {
    override fun onBind(i: Intent) = null

    override fun onStartCommand(intent: Intent?, flags: Int, id: Int): Int {
        Tunnel.resume(this)
        return START_STICKY
    }
}
