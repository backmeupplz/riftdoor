package com.riftdoor

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.res.Configuration
import android.graphics.drawable.RippleDrawable
import android.net.Uri
import android.net.VpnService
import android.os.Build
import android.os.Bundle
import android.os.Parcelable
import android.provider.Settings
import android.text.InputType
import android.text.format.Formatter
import android.util.SparseArray
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.autofill.AutofillManager
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.PopupMenu
import android.widget.RadioButton
import android.widget.TextView
import android.widget.Toast
import org.json.JSONObject

private const val EMAIL = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
private const val PASSWORD = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
private const val WORD = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
private const val LINK = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI

/** What signing in has come to, apart from what's typed in its fields. */
private object Form {
    var new = false
    var server = false
    var code = false
    var error = ""

    /** Signed in a moment ago, and the tunnel is next. */
    var done = false
}

/** Both screens: signing in, and the network. In one column on a phone, and in two or three where there's room. */
class MainActivity : Activity() {
    /** Whether the screen that's up is the network's. */
    private var inside: Boolean? = null

    /** Brings each part of the screen up to date. */
    private val updates = mutableListOf<(JSONObject) -> Unit>()

    private val tick = object : Runnable {
        override fun run() {
            if (!Rift.busy) Rift.look(this@MainActivity)
            Rift.main.postDelayed(this, 1000)
        }
    }

    /** What was typed and how far it was scrolled, from the activity before this one, if the system made it anew. */
    private var kept: Any? = null

    /** What the system kept while the app was gone, which can happen while someone looks for the mail with their code. */
    private var saved: Bundle? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(null)
        kept = lastNonConfigurationInstance
        if (kept != null || state == null) return
        saved = state
        if (Rift.status != null) return // the process lived on, and knows better
        Form.new = state.getBoolean("new")
        Form.code = state.getBoolean("code")
        Form.server = state.getBoolean("server")
    }

    /** Handed over in here. The usual way would hand the system what's in the fields, passwords too. */
    override fun onRetainNonConfigurationInstance(): Any = typed()

    @SuppressLint("MissingSuperCall")
    override fun onSaveInstanceState(out: Bundle) {
        out.putBoolean("new", Form.new)
        out.putBoolean("code", Form.code)
        out.putBoolean("server", Form.server)
        harmless.forEach { id -> findViewById<EditText>(id)?.let { out.putString("$id", it.text.toString()) } }
    }

    private val harmless = listOf(R.id.email, R.id.name, R.id.server)

    private fun typed() = SparseArray<Parcelable>().also { findViewById<View>(R.id.root)?.saveHierarchyState(it) }

    override fun onStart() {
        super.onStart()
        Rift.watcher = ::show
        show()
        tick.run()
    }

    override fun onStop() {
        Rift.main.removeCallbacks(tick)
        if (Rift.watcher == ::show) Rift.watcher = null // or the next activity was faster
        super.onStop()
    }

    /** Folded, turned or resized: another layout with the same things in it. */
    override fun onConfigurationChanged(c: Configuration) {
        super.onConfigurationChanged(c)
        if (inside != null) build(true)
        show()
    }

    private fun show() {
        val s = Rift.status ?: return
        val now = s.text("email") != null
        if (now != inside) {
            inside = now
            build(false)
        }
        updates.forEach { it(s) }
        if (now && Form.done) {
            Form.done = false
            turnOn()
        }
    }

    /** `again` if the same screen is up already. */
    private fun build(again: Boolean) {
        @Suppress("UNCHECKED_CAST")
        val typed = if (again) typed() else kept as SparseArray<Parcelable>?
        kept = null
        val focus = currentFocus?.id ?: View.NO_ID
        updates.clear()
        val width = resources.configuration.screenWidthDp
        val columns = if (inside == true) {
            val devices = devices()
            val rest = arrayOf(exit(), phone())
            when {
                width < 600 -> listOf(column(R.id.first, hero(260), devices, *rest))
                width < 1000 -> listOf(column(R.id.first, hero(0)), column(R.id.second, devices, *rest))
                else -> listOf(column(R.id.first, hero(0)), column(R.id.second, devices), column(R.id.third, *rest))
            }
        } else {
            if (width < 600) listOf(column(R.id.first, welcome(180), form())) else listOf(column(R.id.first, welcome(0)), column(R.id.second, form()))
        }
        val content = LinearLayout(this).apply {
            setPadding(dp(8), 0, dp(8), 0)
            columns.forEach { addView(it, LinearLayout.LayoutParams(0, MATCH_PARENT, 1f)) }
        }
        val root = LinearLayout(this).apply {
            id = R.id.root
            orientation = LinearLayout.VERTICAL
            fitsSystemWindows = true
            isFocusableInTouchMode = true // or the first field would take the focus, and the keyboard cover the screen
            defaultFocusHighlightEnabled = false
            addView(header(), line())
            addView(content, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        }
        setContentView(root)
        saved?.let { s -> harmless.forEach { id -> s.getString("$id")?.let { findViewById<EditText>(id)?.setText(it) } } }
        saved = null
        root.restoreHierarchyState(typed ?: return)
        findViewById<View>(focus)?.requestFocus()
    }

    private fun header() = LinearLayout(this).apply {
        gravity = Gravity.CENTER_VERTICAL
        setPadding(dp(20), dp(8), dp(16), dp(8))
        val name = text(22, bold = true, what = getString(R.string.app_name))
        addView(name, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        addView(button(R.string.feedback, R.color.sun, R.color.space) { feedback() }, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT))
    }

    // ---- The door ----

    /** `height` of the door in dp, or 0 for what the window has left. */
    private fun scene(door: Door, height: Int, vararg under: View) = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        background = shape(R.color.space, 20, R.color.line)
        clipToOutline = true
        door.minimumHeight = dp(200)
        addView(door, if (height > 0) line(dp(height)) else LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        addView(stack(*under, gap = 8).apply { setPadding(dp(20), dp(4), dp(20), dp(20)) }, line())
        if (height == 0) layoutParams = LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f)
    }

    private fun welcome(height: Int): View {
        val door = Door(this)
        door.open = 1f
        return scene(door, height, text(24, R.color.starlight, true, getString(R.string.welcome)), text(16, R.color.dust, what = getString(R.string.about)))
    }

    private fun hero(height: Int): View {
        val door = Door(this)
        val title = text(24, R.color.starlight, true).apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        val detail = text(16, R.color.dust)
        val problem = text(16, R.color.sun)
        val press = button(R.string.turn_on, R.color.sun, R.color.space) { toggle() }
        door.setOnClickListener { toggle() }
        door.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO // the button does the same
        updates += { s ->
            val on = Tunnel.running
            val status = s.optJSONObject("status")
            val connected = on != null && status?.optBoolean("connected") == true
            door.open = if (connected) 1f else if (on != null) 0.25f else 0f
            title.put(getString(if (connected) R.string.open else if (on != null) R.string.opening else R.string.closed))
            val note = status?.text("note").orEmpty()
            detail.put(
                when {
                    connected -> getString(R.string.me, status?.text("name"), status?.text("ip"))
                    on != null -> if (note.isEmpty() || Tunnel.ended.isNotEmpty()) getString(R.string.connecting) else getString(R.string.waiting, note)
                    else -> getString(R.string.closed_detail)
                }
            )
            val exit = s.text("exit")?.ifEmpty { getString(R.string.some_exit) }
            val problems = listOfNotNull(
                Tunnel.ended.takeIf { !connected && it.isNotEmpty() }?.let { getString(R.string.ended, it) },
                note.takeIf { connected && it.isNotEmpty() }?.let { getString(R.string.server_says, it) },
                exit?.takeIf { on == null || (Tunnel.ended.isNotEmpty() && !on.holding) }?.let { getString(R.string.exit_off, it) },
                exit?.takeIf { on != null && !status?.text("exit_problem").isNullOrEmpty() }?.let { getString(R.string.exit_away, it) },
                getString(R.string.strangers).takeIf { (status?.optJSONArray("strangers")?.length() ?: 0) > 0 },
            )
            problem.show(problems.isNotEmpty())
            problem.put(problems.joinToString("\n\n"))
            press.show(on?.alwaysOn() != true)
            press.setText(if (on != null) R.string.turn_off else R.string.turn_on)
            (press.background as RippleDrawable).getDrawable(0).setTint(getColor(if (on != null) R.color.dust else R.color.sun))
        }
        return scene(door, height, title, detail, problem, press)
    }

    private fun toggle() {
        val on = Tunnel.running
        if (on == null) turnOn() else if (!on.alwaysOn()) Tunnel.stop(this)
    }

    private fun turnOn() {
        try {
            val permission = VpnService.prepare(this) ?: return allowed()
            @Suppress("DEPRECATION") // its successor is a library
            startActivityForResult(permission, 1)
        } catch (_: ActivityNotFoundException) {
            say(getString(R.string.no_vpn))
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        if (result == RESULT_OK) allowed() else say(getString(R.string.not_allowed), R.string.vpn_settings) { vpnSettings() }
    }

    private fun allowed() {
        Tunnel.start(this)
        // For when it ends by itself. It works without.
        if (Build.VERSION.SDK_INT >= 33) requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
    }

    private fun vpnSettings() = visit(Intent(Settings.ACTION_VPN_SETTINGS))

    // ---- The network ----

    private class Device(d: JSONObject) {
        val name = d.optString("name")
        val ip: String = d.optString("ip")
        val online = d.optBoolean("online")
        val exit = d.optBoolean("exit")
        val path: String = d.optString("path")
        val sent = d.optLong("sent")
        val received = d.optLong("received")
    }

    private fun all(s: JSONObject) = s.optJSONObject("status")?.optJSONArray("devices").let { a -> List(a?.length() ?: 0) { Device(a!!.getJSONObject(it)) } }

    private fun devices(): View {
        val list = stack()
        val none = text(16, R.color.dim, what = getString(R.string.no_devices)).apply { setTextIsSelectable(true) }
        updates += { s ->
            val all = all(s)
            none.show(all.isEmpty())
            // The rows stay while the devices do, so that a screen reader keeps its place.
            val names = all.map { it.name to it.ip }
            if (list.tag != names) {
                list.tag = names
                list.removeAllViews()
                all.forEach { d -> list.addView(row(d.name, "") { menu(it, d) }, line()) }
            }
            all.forEachIndexed { i, d -> tell(list.getChildAt(i) as LinearLayout, d) }
        }
        return section(R.string.devices, none, list)
    }

    private fun tell(row: LinearLayout, d: Device) {
        val on = Tunnel.running != null
        val name = row.getChildAt(0) as TextView
        val detail = row.getChildAt(1) as TextView
        name.setTextColor(getColor(if (on && d.online) R.color.online else R.color.text))
        val path = when {
            d.path == "relay" -> getString(R.string.relay)
            d.path.startsWith("direct ") -> getString(R.string.direct, d.path.removePrefix("direct "))
            else -> null
        }
        val traffic = if (d.sent + d.received > 0) getString(R.string.traffic, size(d.sent), size(d.received)) else null
        val state = if (on) getString(if (d.online) R.string.online else R.string.offline) else null
        detail.put(listOfNotNull(d.ip, state, path.takeIf { on && d.online }, traffic.takeIf { on }).joinToString(" · "))
    }

    private fun size(n: Long): String = Formatter.formatShortFileSize(this, n)

    private fun menu(at: View, d: Device) = PopupMenu(this, at).apply {
        listOf("${d.name}.rift", d.ip).forEach { what ->
            menu.add(getString(R.string.copy, what)).setOnMenuItemClickListener { copy(what); true }
        }
        show()
    }

    private fun exit(): View {
        val list = stack()
        val about = text(14, R.color.dim)
        updates += { s ->
            val exits = all(s).filter { it.exit }
            val chosen = s.text("exit")
            about.put(getString(if (exits.isEmpty() && chosen == null) R.string.no_exits else R.string.exit_about))
            val names = if (exits.isEmpty() && chosen == null) emptyList() else listOf<String?>(null) + exits.map { it.name }
            if (list.tag != names) {
                list.tag = names
                list.removeAllViews()
                names.forEach { name ->
                    val b = RadioButton(this)
                    b.text = name ?: getString(R.string.no_exit)
                    b.textSize = 16f
                    b.minimumHeight = dp(48)
                    b.setTextColor(getColor(R.color.text))
                    b.setOnClickListener { ask(JSONObject().put("do", "exit").put("name", name ?: JSONObject.NULL)) }
                    list.addView(b, line())
                }
            }
            if (!Rift.busy) names.forEachIndexed { i, name -> (list.getChildAt(i) as RadioButton).isChecked = name == chosen }
        }
        return section(R.string.exit, list, about)
    }

    private fun phone(): View {
        val name = row("", getString(R.string.rename)) { rename() }
        val always = row(getString(R.string.always_on), getString(R.string.always_on_about)) { vpnSettings() }
        val print = row(getString(R.string.fingerprint), "", null)
        val out = row(getString(R.string.log_out), "") { logOut() }
        val delete = row(getString(R.string.delete), getString(R.string.delete_about)) { delete() }
        val links = LinearLayout(this)
        listOf(link(R.string.source, "https://github.com/backmeupplz/riftdoor"), privacy()).forEach {
            links.addView(it, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT).apply { marginEnd = dp(20) })
        }
        updates += { s ->
            val status = s.optJSONObject("status")
            // As the others see it, which may have a number behind it, once they do.
            val named = s.text("name").orEmpty()
            val known = status?.text("name").orEmpty()
            (name.getChildAt(0) as TextView).put(if (Tunnel.running != null && known.startsWith(named)) known else named)
            val account = getString(R.string.account, s.text("email"), s.text("server")?.substringAfter("://"))
            (out.getChildAt(1) as TextView).put(if (Rift.busy) getString(R.string.busy) else account) // a server may take its time
            val network = status?.text("network").orEmpty()
            print.show(network.isNotEmpty())
            (print.getChildAt(1) as TextView).put(getString(R.string.fingerprint_about, network))
        }
        return section(R.string.phone, name, always, print, out, delete, text(14, R.color.dim, what = getString(R.string.version, BuildConfig.VERSION_NAME)), links)
    }

    private fun link(what: Int, where: String) = text(14, R.color.accent, what = getString(what)).apply {
        gravity = Gravity.CENTER_VERTICAL
        pressable(null) { visit(Intent(Intent.ACTION_VIEW, Uri.parse(where))) }
    }

    private fun privacy() = link(R.string.privacy, "https://riftdoor.com/privacy")

    private fun rename() {
        val name = field(R.id.name, R.string.name, WORD, null).apply { setText(Rift.status?.text("name")) }
        dialog(R.string.rename, 0, R.string.save, name) { d ->
            d.dismiss()
            ask(JSONObject().put("do", "name").put("name", name.text.toString()))
        }
    }

    private fun logOut() = dialog(R.string.log_out, R.string.log_out_about, R.string.log_out) { d ->
        d.dismiss()
        Tunnel.stop(this)
        ask(JSONObject().put("do", "log_out")) { problem -> if (problem is String) say(getString(R.string.not_confirmed, problem)) }
    }

    private fun delete() {
        val password = field(R.id.password, R.string.password, PASSWORD, View.AUTOFILL_HINT_PASSWORD)
        val code = field(R.id.code, R.string.code, InputType.TYPE_CLASS_NUMBER, null).apply { show(false) }
        dialog(R.string.delete, R.string.delete_warning, R.string.delete, password, code) { d ->
            val button = d.getButton(AlertDialog.BUTTON_POSITIVE)
            button.isEnabled = false
            button.setText(R.string.busy)
            val command = JSONObject().put("do", "delete_account").put("password", password.text.toString())
            if (code.text.isNotEmpty()) command.put("code", code.text.toString())
            Rift.ask(this, command) { a ->
                button.isEnabled = true
                button.setText(R.string.delete)
                if (a.text("code") == "need_code") {
                    code.show(true)
                    code.requestFocus()
                } else {
                    if (!isDestroyed) d.dismiss()
                    a.text("error")?.let { say(it) } ?: Tunnel.stop(this)
                }
            }
        }
    }

    // ---- Signing in ----

    private fun form(): View {
        val email = field(R.id.email, R.string.email, EMAIL, View.AUTOFILL_HINT_EMAIL_ADDRESS)
        val password = field(R.id.password, R.string.password, PASSWORD, View.AUTOFILL_HINT_PASSWORD)
        val again = field(R.id.again, R.string.again, PASSWORD, "newPassword")
        val code = field(R.id.code, R.string.code, InputType.TYPE_CLASS_NUMBER, "2faAppOTPCode")
        val name = field(R.id.name, R.string.name, WORD, null)
        val server = field(R.id.server, R.string.server, LINK, null)
        val about = text(14, R.color.dim)
        val error = text(16, R.color.bad).apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_ASSERTIVE }
        val submit = button(R.string.log_in, R.color.sun, R.color.space) { signIn(email, password, again, code, name, server) }
        submit.id = R.id.submit
        name.setText(Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL)
        listOf(email, password, again, code, name, server).forEach {
            it.imeOptions = EditorInfo.IME_ACTION_NEXT
            it.setOnEditorActionListener { _, _, key -> if (key?.keyCode == KeyEvent.KEYCODE_ENTER && key.action == KeyEvent.ACTION_DOWN) submit.performClick() else false }
        }
        val tabs = listOf(false to R.string.log_in, true to R.string.sign_up).map { (new, what) ->
            new to button(what, R.color.card, R.color.text) {}
        }
        val own = text(14, R.color.accent, what = getString(R.string.own_server)).apply {
            gravity = Gravity.CENTER_VERTICAL
            pressable(null) { Form.server = !Form.server; show() }
        }
        updates += {
            tabs.forEach { (new, b) ->
                b.isSelected = Form.new == new
                b.setTextColor(getColor(if (b.isSelected) R.color.back else R.color.text))
                b.pressable(shape(if (b.isSelected) R.color.text else R.color.card, 24, R.color.line)) {
                    if (!Rift.busy && Form.new != new) {
                        Form.new = new
                        Form.code = false
                        Form.error = ""
                        code.setText("")
                        show()
                    }
                }
            }
            password.setAutofillHints(if (Form.new) "newPassword" else View.AUTOFILL_HINT_PASSWORD)
            again.show(Form.new)
            code.show(Form.code)
            server.show(Form.server)
            code.setHint(if (Form.new) R.string.mailed_code else R.string.code)
            code.setAutofillHints(if (Form.new) "emailOTPCode" else "2faAppOTPCode")
            val type = if (Form.new) WORD else InputType.TYPE_CLASS_NUMBER
            if (code.inputType != type) code.inputType = type
            about.setText(if (!Form.new) R.string.log_in_about else if (Form.code) R.string.mailed else R.string.sign_up_about)
            error.put(Form.error)
            error.show(Form.error.isNotEmpty())
            submit.isEnabled = !Rift.busy
            submit.alpha = if (Rift.busy) 0.5f else 1f
            submit.setText(if (Rift.busy) R.string.busy else if (Form.new) R.string.sign_up else R.string.log_in)
        }
        val both = LinearLayout(this).apply { tabs.forEach { (_, b) -> addView(b, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f).apply { marginEnd = dp(8) }) } }
        val called = stack(text(14, R.color.dim, what = getString(R.string.name)), name, gap = 4)
        return stack(both, email, password, again, code, called, own, server, error, submit, about, privacy(), gap = 12)
    }

    private fun signIn(email: EditText, password: EditText, again: EditText, code: EditText, name: EditText, server: EditText) {
        if (Rift.busy) return
        Form.error = when {
            email.text.isBlank() || password.text.isEmpty() -> getString(R.string.missing)
            Form.new && password.text.toString() != again.text.toString() -> getString(R.string.different)
            else -> ""
        }
        if (Form.error.isNotEmpty()) return show()
        val command = JSONObject().put("do", "sign_in").put("new", Form.new).put("email", email.text.trim().toString())
            .put("password", password.text.toString()).put("name", name.text.toString())
        val sent = Form.code && code.text.isNotBlank()
        if (sent) command.put("code", code.text.trim().toString())
        if (Form.server && server.text.isNotBlank()) command.put("server", server.text.trim().toString())
        Rift.ask(this, command) { a ->
            val mailed = a.text("code") == "confirm"
            val needed = mailed || a.text("code") == "need_code"
            // Without a code it only asks. With one, that was wrong.
            Form.error = if (needed && !sent) "" else if (mailed) getString(R.string.wrong_code) else a.text("error").orEmpty()
            if (needed) Form.code = true
            if (a.has("ok")) {
                getSystemService(AutofillManager::class.java)?.commit()
                Form.code = false
                Form.done = true
            }
            show()
            if (needed) findViewById<View>(R.id.code)?.requestFocus()
        }
    }

    // ---- The rest ----

    private fun ask(command: JSONObject, then: (Any?) -> Unit = {}) = Rift.ask(this, command) { a -> a.text("error")?.let { say(it) } ?: then(a.opt("ok")) }

    private fun say(what: String, action: Int = 0, act: () -> Unit = {}) {
        if (isDestroyed) return
        val d = AlertDialog.Builder(this).setMessage(what).setPositiveButton(R.string.ok, null)
        if (action != 0) d.setNeutralButton(action) { _, _ -> act() }
        d.show()
    }

    /** One with fields, which stays until `submit` dismisses it. */
    private fun dialog(title: Int, about: Int, button: Int, vararg fields: EditText, submit: (AlertDialog) -> Unit) {
        val box = stack(*fields, gap = 8).apply { setPadding(dp(24), dp(12), dp(24), 0) }
        val d = AlertDialog.Builder(this).setTitle(title).setView(box).setPositiveButton(button, null).setNegativeButton(R.string.cancel, null)
        if (about != 0) d.setMessage(about)
        val shown = d.show()
        shown.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener { submit(shown) }
    }

    private fun visit(where: Intent) {
        try {
            startActivity(where)
        } catch (_: ActivityNotFoundException) {
            say(getString(R.string.no_app, where.data ?: ""))
        }
    }

    private fun copy(what: String) {
        getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(getString(R.string.app_name), what))
        // Newer systems say so themselves.
        if (Build.VERSION.SDK_INT < 33) Toast.makeText(this, R.string.copied, Toast.LENGTH_SHORT).show()
    }

    /** An email with what we'd have to ask for otherwise, and nothing about the network or the account. */
    private fun feedback() {
        val subject = "Riftdoor feedback (Android ${BuildConfig.VERSION_NAME})"
        val body = "\n\n--\nRiftdoor ${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})\n" +
            "Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})\n${Build.MANUFACTURER} ${Build.MODEL}\n"
        val address = "support@borodutch.com"
        try {
            startActivity(Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:$address?subject=${Uri.encode(subject)}&body=${Uri.encode(body.replace("\n", "\r\n"))}")))
        } catch (_: ActivityNotFoundException) {
            copy("$address\n$subject$body")
            say(getString(R.string.no_email, address))
        }
    }
}
