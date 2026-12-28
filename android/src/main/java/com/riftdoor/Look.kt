package com.riftdoor

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.os.Build
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

// The few shapes the screens are made of.

fun Context.dp(n: Int) = (n * resources.displayMetrics.density).toInt()

fun Context.shape(color: Int, radius: Int, line: Int = 0) = GradientDrawable().apply {
    setColor(getColor(color))
    cornerRadius = dp(radius).toFloat()
    if (line != 0) setStroke(dp(1), getColor(line))
}

/** Something to press: it ripples, and is tall enough for a thumb. */
fun View.pressable(shape: GradientDrawable?, press: (View) -> Unit) {
    val mask = shape ?: context.shape(R.color.card, 12)
    background = RippleDrawable(ColorStateList.valueOf(context.getColor(R.color.dim) and 0x40FFFFFF), shape, mask)
    minimumHeight = context.dp(48)
    setOnClickListener(press)
}

fun Context.text(size: Int, color: Int = R.color.text, bold: Boolean = false, what: CharSequence = "") = TextView(this).apply {
    text = what
    textSize = size.toFloat()
    setTextColor(getColor(color))
    if (bold) typeface = Typeface.DEFAULT_BOLD
}

fun Context.button(what: Int, color: Int, ink: Int, press: (View) -> Unit) = Button(this, null, 0).apply {
    setText(what)
    textSize = 16f
    gravity = Gravity.CENTER
    typeface = Typeface.DEFAULT_BOLD
    setTextColor(getColor(ink))
    setPadding(dp(20), dp(8), dp(20), dp(8))
    pressable(shape(color, 24), press)
}

fun Context.field(id: Int, label: Int, type: Int, fill: String?) = EditText(this).apply {
    this.id = id
    setHint(label)
    inputType = type
    typeface = Typeface.DEFAULT // a password's is another one
    setTextColor(getColor(R.color.text))
    setHintTextColor(getColor(R.color.dim))
    background = shape(R.color.card, 12, R.color.line)
    setPadding(dp(16), dp(14), dp(16), dp(14))
    if (fill != null) setAutofillHints(fill) else importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
}

fun Context.stack(vararg views: View, gap: Int = 0) = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    views.forEachIndexed { i, v -> addView(v, (v.layoutParams as? LinearLayout.LayoutParams ?: line()).apply { if (i > 0) topMargin = dp(gap) }) }
}

fun line(height: Int = WRAP_CONTENT) = LinearLayout.LayoutParams(MATCH_PARENT, height)

/** A card with a heading. */
fun Context.section(title: Int, vararg views: View) = stack(
    text(18, bold = true, what = getString(title)).apply { if (Build.VERSION.SDK_INT >= 28) isAccessibilityHeading = true },
    *views,
    gap = 8,
).apply {
    background = shape(R.color.card, 20, R.color.line)
    setPadding(dp(20), dp(16), dp(20), dp(16))
}

/** One of the columns, which scrolls by itself. */
fun Context.column(id: Int, vararg views: View) = ScrollView(this).apply {
    this.id = id
    isFillViewport = true
    isVerticalScrollBarEnabled = false
    addView(stack(*views, gap = 12).apply { setPadding(dp(8), dp(4), dp(8), dp(16)) }, ViewGroup.LayoutParams(MATCH_PARENT, MATCH_PARENT))
}

/** Two lines that do something. */
fun Context.row(title: CharSequence, detail: CharSequence, press: ((View) -> Unit)?) =
    stack(text(16, what = title), text(14, R.color.dim, what = detail)).apply {
        setPadding(0, dp(8), 0, dp(8))
        if (press != null) pressable(null, press)
    }

/** Only if it's new, since a screen reader hears of every change. */
fun TextView.put(what: CharSequence) {
    if (text.toString() != what.toString()) text = what
}

fun View.show(on: Boolean) {
    visibility = if (on) View.VISIBLE else View.GONE
}
