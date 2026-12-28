package com.riftdoor

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.Shader
import android.view.View
import android.view.animation.OvershootInterpolator
import kotlin.math.max
import kotlin.math.min
import kotlin.math.tan
import kotlin.random.Random

/** The door from riftdoor.com, in space. It opens when the network does. */
class Door(c: Context) : View(c) {
    private val room = c.getDrawable(R.drawable.room)!!
    private val leaf = c.getDrawable(R.drawable.leaf)!!
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val spill = Path().apply { moveTo(0f, 420f); lineTo(220f, 420f); lineTo(310f, 520f); lineTo(-90f, 520f); close() }
    private val stars = Random(7).let { r -> List(70) { Triple(r.nextFloat(), r.nextFloat(), r.nextFloat()) } }
    private val halo = RadialGradient(110f, 210f, 330f, intArrayOf(0xFFFF9A50.toInt(), 0x00FF9A50), null, Shader.TileMode.CLAMP)
    private val floor = LinearGradient(0f, 420f, 0f, 520f, 0xFFFFB566.toInt(), 0x00FFB566, Shader.TileMode.CLAMP)
    private var swing: ValueAnimator? = null
    private var ajar = 0f

    /** 0 is closed. A little is on its way: Riftdoor runs, but hasn't reached the server. */
    var open = 0f
        set(to) {
            if (field == to) return
            field = to
            swing?.cancel()
            swing = ValueAnimator.ofFloat(ajar, to).apply {
                duration = 900
                interpolator = OvershootInterpolator(if (to > ajar) 1f else 0f)
                addUpdateListener { ajar = max(0f, it.animatedValue as Float); invalidate() }
                if (isAttachedToWindow) start() else ajar = to
            }
        }

    override fun onDraw(canvas: Canvas) {
        paint.shader = null
        for ((x, y, size) in stars) {
            paint.color = Color.argb((60 + 160 * size).toInt(), 220, 235, 255)
            canvas.drawCircle(x * width, y * height, resources.displayMetrics.density * (0.4f + size * size), paint)
        }
        // The door is 220 by 420, and the picture is that with room around it, for the light.
        val scale = min(height / 540f, width / 330f)
        canvas.save()
        canvas.translate((width - 220 * scale) / 2, 20 * scale)
        canvas.scale(scale, scale)
        paint.shader = halo
        paint.alpha = (150 * min(1f, 0.15f + ajar)).toInt()
        canvas.drawCircle(110f, 210f, 330f, paint)
        paint.shader = floor
        paint.alpha = (140 * min(1f, ajar)).toInt()
        canvas.drawPath(spill, paint)
        room.setBounds(0, 0, 220, 420)
        room.draw(canvas)
        canvas.save()
        canvas.clipRect(0, 0, 220, 420)
        canvas.scale(max(0.1f, 1 - 0.87f * ajar), 1f)
        canvas.skew(0f, tan(Math.toRadians(9.0 * ajar)).toFloat())
        leaf.setBounds(0, 0, 220, 420)
        leaf.draw(canvas)
        canvas.restore()
        paint.shader = null
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = 5f
        paint.color = 0xFFFFD9A0.toInt()
        canvas.drawRect(0f, 0f, 220f, 420f, paint)
        paint.style = Paint.Style.FILL
        canvas.restore()
    }
}
