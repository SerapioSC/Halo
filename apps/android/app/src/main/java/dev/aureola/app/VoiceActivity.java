package dev.aureola.app;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.media.AudioAttributes;
import android.media.MediaPlayer;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.util.ArrayList;
import java.util.concurrent.TimeUnit;

import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;

/**
 * Talk to Aureola from anywhere on the phone (the tile, the shortcut, or saying "Aureola"): it listens,
 * sends what you said to the PC, shows and says the answer in Gemini's voice, then listens a little
 * more for a follow-up.
 */
public class VoiceActivity extends Activity {
    static final String EXTRA_COMMAND = "command";
    private static final long KEEP_SESSION_MS = 10 * 60_000;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final OkHttpClient http = new OkHttpClient.Builder()
            .connectTimeout(20, TimeUnit.SECONDS).readTimeout(6, TimeUnit.MINUTES).build();
    private RingView ring;
    private TextView status, heard, answer;
    private SpeechRecognizer recognizer;
    private MediaPlayer player;
    private boolean followUp;
    private android.speech.tts.TextToSpeech tts;
    private boolean gone;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        requestWindowFeature(Window.FEATURE_NO_TITLE);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED | WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON);
        EarService.pause(this, true);
        build();
        String command = getIntent().getStringExtra(EXTRA_COMMAND);
        if (Prefs.token(this) == null) {
            say("Conecte ao PC primeiro, em Controle do celular.", false);
        } else if (command != null && !command.trim().isEmpty()) {
            ask(command.trim());
        } else {
            listen();
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        String command = intent.getStringExtra(EXTRA_COMMAND);
        stopAll();
        if (command != null && !command.trim().isEmpty()) ask(command.trim()); else listen();
    }

    @Override
    protected void onDestroy() {
        gone = true;
        stopAll();
        EarService.pause(this, false);
        super.onDestroy();
    }

    private void stopAll() {
        if (recognizer != null) { recognizer.destroy(); recognizer = null; }
        if (player != null) { try { player.stop(); } catch (Exception ignored) {} player.release(); player = null; }
        if (tts != null) { tts.shutdown(); tts = null; }
    }

    // ---------- listening ----------

    private void listen() {
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.RECORD_AUDIO}, 1);
            return;
        }
        if (!SpeechRecognizer.isRecognitionAvailable(this)) {
            say("Este celular não tem reconhecimento de voz (instale o app Google).", false);
            return;
        }
        ring.setMood(RingView.Mood.LISTENING);
        status.setText(followUp ? "Pode continuar…" : "Pode falar");
        heard.setText("");
        recognizer = SpeechRecognizer.createSpeechRecognizer(this);
        recognizer.setRecognitionListener(new RecognitionListener() {
            @Override public void onReadyForSpeech(Bundle b) {}
            @Override public void onBeginningOfSpeech() {}
            @Override public void onRmsChanged(float db) { ring.setLevel((db + 2) / 12f); }
            @Override public void onBufferReceived(byte[] buffer) {}
            @Override public void onEndOfSpeech() { ring.setMood(RingView.Mood.THINKING); }
            @Override public void onEvent(int type, Bundle b) {}
            @Override public void onPartialResults(Bundle b) {
                String text = first(b);
                if (text != null) heard.setText(text);
            }
            @Override public void onResults(Bundle b) {
                String text = first(b);
                recognizer.destroy();
                recognizer = null;
                if (text == null || text.trim().isEmpty()) { finish(); return; }
                ask(text);
            }
            @Override public void onError(int error) {
                if (recognizer != null) { recognizer.destroy(); recognizer = null; }
                // Nothing said: just go.
                if (error == SpeechRecognizer.ERROR_NO_MATCH || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT || followUp) { finish(); return; }
                say("Não consegui ouvir (erro " + error + "). Tente de novo.", false);
            }
        });
        Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE, "pt-BR")
                .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true);
        recognizer.startListening(intent);
    }

    private static String first(Bundle bundle) {
        ArrayList<String> texts = bundle.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
        return texts == null || texts.isEmpty() ? null : texts.get(0);
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        if (results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED) listen();
        else say("Sem o microfone não dá para ouvir. Libere em Controle do celular.", false);
    }

    // ---------- asking the PC ----------

    private void ask(String text) {
        heard.setText("“" + text + "”");
        status.setText("Pensando…");
        answer.setText("");
        ring.setMood(RingView.Mood.THINKING);
        new Thread(() -> {
            String reply;
            boolean done = false;
            try {
                JSONObject body = new JSONObject().put("text", text);
                String session = session();
                if (session != null) body.put("session_id", session);
                Request request = new Request.Builder().url(Prefs.base(this) + "/api/ask")
                        .header("Authorization", "Bearer " + Prefs.token(this))
                        .post(RequestBody.create(body.toString(), MediaType.get("application/json")))
                        .build();
                try (Response response = http.newCall(request).execute()) {
                    JSONObject json = new JSONObject(response.body().string());
                    if (!response.isSuccessful()) throw new Exception(json.optString("error", "o PC respondeu " + response.code()));
                    keepSession(json.optString("session_id", null));
                    reply = json.optString("answer", "");
                    done = json.optBoolean("done", true);
                }
            } catch (Exception e) {
                String why = e.getMessage() == null ? e.toString() : e.getMessage();
                reply = why.contains("resolve") || why.contains("connect") || why.contains("timeout")
                        ? "Não achei o PC. Ele está ligado, com a Auréola e o Tailscale abertos?" : "Deu um problema: " + why;
            }
            String shown = reply;
            boolean more = done;
            main.post(() -> { if (!gone) say(shown, more); });
        }).start();
    }

    private String session() {
        android.content.SharedPreferences p = getSharedPreferences("aureola", MODE_PRIVATE);
        long at = p.getLong("voice_at", 0);
        return System.currentTimeMillis() - at < KEEP_SESSION_MS ? p.getString("voice_session", null) : null;
    }

    private void keepSession(String id) {
        if (id == null) return;
        getSharedPreferences("aureola", MODE_PRIVATE).edit()
                .putString("voice_session", id).putLong("voice_at", System.currentTimeMillis()).apply();
    }

    // ---------- answering ----------

    /** Shows the answer and says it in Gemini's voice; then, if it was a real answer, listens again. */
    private void say(String text, boolean thenListen) {
        answer.setText(text);
        status.setText("");
        ring.setMood(RingView.Mood.SPEAKING);
        new Thread(() -> {
            File wav = null;
            try {
                Request request = new Request.Builder().url(Prefs.base(this) + "/api/speech")
                        .header("Authorization", "Bearer " + Prefs.token(this))
                        .post(RequestBody.create(new JSONObject().put("text", text).toString(), MediaType.get("application/json")))
                        .build();
                try (Response response = http.newCall(request).execute()) {
                    if (response.code() == 200 && response.body() != null) {
                        wav = new File(getCacheDir(), "answer.wav");
                        try (FileOutputStream out = new FileOutputStream(wav)) { out.write(response.body().bytes()); }
                    }
                }
            } catch (Exception ignored) {}
            File sound = wav;
            main.post(() -> {
                if (gone) return;
                if (sound == null) { phoneVoice(text, thenListen); return; }
                try {
                    player = new MediaPlayer();
                    player.setAudioAttributes(new AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_ASSISTANT)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build());
                    player.setDataSource(sound.getPath());
                    player.setOnCompletionListener(mp -> after(thenListen));
                    player.prepare();
                    player.start();
                } catch (Exception e) {
                    after(thenListen);
                }
            });
        }).start();
    }

    /** Without Gemini's voice (no quota, no internet): the phone's own. */
    private void phoneVoice(String text, boolean thenListen) {
        tts = new android.speech.tts.TextToSpeech(this, ok -> {
            if (ok != android.speech.tts.TextToSpeech.SUCCESS || gone) { main.post(() -> after(thenListen)); return; }
            tts.setLanguage(new java.util.Locale("pt", "BR"));
            tts.setOnUtteranceProgressListener(new android.speech.tts.UtteranceProgressListener() {
                @Override public void onStart(String id) {}
                @Override public void onDone(String id) { main.post(() -> after(thenListen)); }
                @Override public void onError(String id) { main.post(() -> after(thenListen)); }
            });
            tts.speak(text.replaceAll("[*_#`>]", ""), android.speech.tts.TextToSpeech.QUEUE_FLUSH, null, "answer");
        });
    }

    private void after(boolean thenListen) {
        if (player != null) { player.release(); player = null; }
        if (gone) return;
        if (thenListen) {
            followUp = true;
            listen();
        } else {
            ring.setMood(RingView.Mood.IDLE);
            main.postDelayed(() -> { if (!gone && recognizer == null && player == null) finish(); }, 6000);
        }
    }

    // ---------- the sheet ----------

    private void build() {
        FrameLayout shade = new FrameLayout(this);
        shade.setBackgroundColor(Color.argb(120, 0, 0, 0));
        shade.setOnClickListener(v -> finish());

        LinearLayout sheet = new LinearLayout(this);
        sheet.setOrientation(LinearLayout.VERTICAL);
        sheet.setGravity(Gravity.CENTER_HORIZONTAL);
        sheet.setPadding(dp(24), dp(18), dp(24), dp(28));
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(Color.parseColor("#050506"));
        bg.setCornerRadii(new float[] {dp(28), dp(28), dp(28), dp(28), 0, 0, 0, 0});
        sheet.setBackground(bg);
        sheet.setOnClickListener(v -> { if (recognizer == null && player == null) { followUp = false; listen(); } });

        ring = new RingView(this);
        sheet.addView(ring, new LinearLayout.LayoutParams(dp(150), dp(150)));
        status = label(15, Color.parseColor("#B0A48E"), false);
        heard = label(17, Color.parseColor("#F6EFE1"), false);
        answer = label(18, Color.parseColor("#F6EFE1"), true);
        answer.setMaxLines(9);
        sheet.addView(status);
        sheet.addView(heard);
        sheet.addView(answer);

        FrameLayout.LayoutParams at = new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM);
        shade.addView(sheet, at);
        setContentView(shade);
        getWindow().setLayout(WindowManager.LayoutParams.MATCH_PARENT, WindowManager.LayoutParams.MATCH_PARENT);
    }

    private TextView label(int sp, int color, boolean bold) {
        TextView view = new TextView(this);
        view.setTextColor(color);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        view.setGravity(Gravity.CENTER);
        if (bold) view.setTypeface(Typeface.DEFAULT_BOLD);
        view.setPadding(0, dp(6), 0, 0);
        view.setTextAlignment(View.TEXT_ALIGNMENT_CENTER);
        return view;
    }

    private int dp(int value) {
        return Math.round(TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value, getResources().getDisplayMetrics()));
    }
}
