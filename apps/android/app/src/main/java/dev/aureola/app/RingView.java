package dev.aureola.app;

import android.content.Context;
import android.graphics.BlurMaskFilter;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.view.View;

/** Aureola's ring, alive: breathes while listening (with your voice), turns while thinking, pulses while speaking. */
public class RingView extends View {
    enum Mood { LISTENING, THINKING, SPEAKING, IDLE }

    private final Paint glow = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint line = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint arc = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF box = new RectF();
    private Mood mood = Mood.IDLE;
    private float level;
    private final long born = System.currentTimeMillis();

    public RingView(Context context) {
        super(context);
        setLayerType(LAYER_TYPE_SOFTWARE, null); // the blur needs it
        glow.setStyle(Paint.Style.STROKE);
        glow.setColor(Color.parseColor("#F0C257"));
        line.setStyle(Paint.Style.STROKE);
        line.setColor(Color.parseColor("#BFF1FF"));
        arc.setStyle(Paint.Style.STROKE);
        arc.setStrokeCap(Paint.Cap.ROUND);
        arc.setColor(Color.WHITE);
    }

    void setMood(Mood mood) {
        this.mood = mood;
        invalidate();
    }

    /** The microphone's loudness, 0 to 1. */
    void setLevel(float level) {
        this.level = Math.max(0, Math.min(1, level));
    }

    @Override
    protected void onDraw(Canvas canvas) {
        float t = (System.currentTimeMillis() - born) / 1000f;
        float size = Math.min(getWidth(), getHeight());
        float cx = getWidth() / 2f, cy = getHeight() / 2f;
        float r = size * 0.32f;
        float breathe;
        switch (mood) {
            case LISTENING: breathe = 1 + 0.04f * (float) Math.sin(t * 3) + 0.12f * level; break;
            case SPEAKING: breathe = 1 + 0.06f * (float) Math.abs(Math.sin(t * 6)); break;
            case THINKING: breathe = 1 + 0.02f * (float) Math.sin(t * 2); break;
            default: breathe = 1 + 0.015f * (float) Math.sin(t * 1.5);
        }
        r *= breathe;
        float width = size * 0.035f;
        glow.setStrokeWidth(width * 3.2f);
        glow.setMaskFilter(new BlurMaskFilter(size * 0.07f, BlurMaskFilter.Blur.NORMAL));
        glow.setAlpha(mood == Mood.IDLE ? 110 : 190);
        canvas.drawCircle(cx, cy, r, glow);
        line.setStrokeWidth(width);
        canvas.drawCircle(cx, cy, r, line);
        if (mood == Mood.THINKING) {
            arc.setStrokeWidth(width * 1.1f);
            box.set(cx - r, cy - r, cx + r, cy + r);
            canvas.drawArc(box, (t * 240) % 360, 70, false, arc);
        }
        postInvalidateOnAnimation();
    }
}
