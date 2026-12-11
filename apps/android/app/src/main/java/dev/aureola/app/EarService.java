package dev.aureola.app;

import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaRecorder;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.PowerManager;
import android.provider.Settings;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;

import java.io.IOException;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.Locale;

/**
 * "Aureola, …" from anywhere. The microphone stays open, steadily (one recording, so the microphone
 * mark does not blink), and only listens for loudness, which costs next to nothing. When someone
 * speaks, the phone's speech recognition hears those words (fed from this same recording on
 * Android 13+, with the second before so "Aureola" is not cut off) and, if they start with Aureola's
 * name, {@link VoiceActivity} opens with the rest. Only while the screen is on.
 */
public class EarService extends Service {
    static final String ACTION_PAUSE = "dev.aureola.app.EAR_PAUSE";
    static final String ACTION_RESUME = "dev.aureola.app.EAR_RESUME";
    private static final int NOTICE_ID = 3;
    /** How Aureola's name comes out of the recognizer. */
    private static final String[] NAMES = {"aureola", "ralo", "rêilo", "reilo", "reilou", "hélio", "hello", "rálo", "alô aureola"};

    private static final int RATE = 16000;
    /** 20 ms of 16-bit mono sound. */
    private static final int FRAME = 640;
    /** The sound kept from before the words began: 0.9 s. */
    private static final int PREROLL = RATE * 2 * 9 / 10;
    /** The longest a hearing may take. */
    private static final long LONGEST_MS = 10_000;

    static volatile boolean running;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable retry = this::begin;
    private final Runnable tooLong = () -> finishHearing(null, true);
    private SpeechRecognizer recognizer;
    private boolean paused;
    private boolean screenOn = true;
    private int failures;
    /** Whether the recognizer can take our recording (Android 13+); else it opens the microphone itself. */
    private boolean feedable = Build.VERSION.SDK_INT >= 33;

    // The steady recording, on a thread of its own.
    private volatile Thread loop;
    private volatile boolean hearing;
    private volatile OutputStream pipe;
    private volatile boolean prerollDue;
    private volatile long quietUntil;
    private ParcelFileDescriptor pipeRead;
    private final byte[] ring = new byte[PREROLL];
    private int ringAt;
    private boolean ringFull;

    private final BroadcastReceiver screen = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            screenOn = Intent.ACTION_SCREEN_ON.equals(intent.getAction());
            if (screenOn) begin(); else end();
        }
    };

    static boolean wanted(Context context) {
        return context.getSharedPreferences("aureola", MODE_PRIVATE).getBoolean("ear", false);
    }

    static void setWanted(Context context, boolean on) {
        context.getSharedPreferences("aureola", MODE_PRIVATE).edit().putBoolean("ear", on).apply();
        if (on) context.startForegroundService(new Intent(context, EarService.class));
        else context.stopService(new Intent(context, EarService.class));
    }

    /** The voice screen takes the microphone while it is open. */
    static void pause(Context context, boolean pause) {
        if (!running) return;
        try {
            context.startService(new Intent(context, EarService.class).setAction(pause ? ACTION_PAUSE : ACTION_RESUME));
        } catch (Exception ignored) {}
    }

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel("ear", "Chamar pela voz", NotificationManager.IMPORTANCE_MIN));
        PendingIntent open = PendingIntent.getActivity(this, 3, new Intent(this, SetupActivity.class), PendingIntent.FLAG_IMMUTABLE);
        Notification notice = new Notification.Builder(this, "ear")
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle("Aureola está ouvindo")
                .setContentText("Diga “Aureola” e o que precisa (só com a tela ligada)")
                .setContentIntent(open)
                .setOngoing(true)
                .build();
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            stopSelf();
            return;
        }
        try {
            if (Build.VERSION.SDK_INT >= 30) startForeground(NOTICE_ID, notice, ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE);
            else startForeground(NOTICE_ID, notice);
        } catch (Exception e) {
            // Android refuses the microphone from the background: it starts next time the app opens.
            stopSelf();
            return;
        }
        running = true;
        IntentFilter filter = new IntentFilter(Intent.ACTION_SCREEN_ON);
        filter.addAction(Intent.ACTION_SCREEN_OFF);
        registerReceiver(screen, filter);
        screenOn = getSystemService(PowerManager.class).isInteractive();
        begin();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_PAUSE.equals(intent.getAction())) {
            paused = true;
            end();
        } else if (intent != null && ACTION_RESUME.equals(intent.getAction())) {
            paused = false;
            quietUntil = System.currentTimeMillis() + 1000;
            later(600);
        }
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        running = false;
        end();
        try { unregisterReceiver(screen); } catch (Exception ignored) {}
        super.onDestroy();
    }

    // ---------- the steady recording ----------

    private void begin() {
        if (paused || !screenOn || !running) return;
        if (loop == null) {
            hearing = true;
            Thread thread = new Thread(this::listenForVoice, "aureola-ear");
            loop = thread;
            thread.start();
        }
    }

    private void end() {
        main.removeCallbacks(retry);
        stopRecognizer();
        hearing = false;
        Thread thread = loop;
        loop = null;
        if (thread != null) {
            try { thread.join(400); } catch (InterruptedException ignored) {}
        }
    }

    private void later(long ms) {
        main.removeCallbacks(retry);
        main.postDelayed(retry, ms);
    }

    /** Records steadily; when the sound turns into a voice, has it heard. */
    private void listenForVoice() {
        AudioRecord mic = null;
        boolean handOver = false;
        try {
            int least = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
            mic = new AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, RATE, AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT, Math.max(least, FRAME * 16));
            if (mic.getState() != AudioRecord.STATE_INITIALIZED) throw new IllegalStateException("no microphone");
            mic.startRecording();
            byte[] frame = new byte[FRAME];
            double floor = 200;
            int loud = 0;
            ringAt = 0;
            ringFull = false;
            while (hearing) {
                int n = mic.read(frame, 0, FRAME);
                if (n < 0) break;
                if (n == 0) continue;
                OutputStream out = pipe;
                if (out != null) {
                    // The recognizer is hearing this recording.
                    try {
                        if (prerollDue) { prerollDue = false; writeRing(out); }
                        out.write(frame, 0, n);
                    } catch (IOException e) {
                        pipe = null;
                    }
                    continue;
                }
                keep(frame, n);
                double level = level(frame, n);
                // The room's own noise, learned slowly; a voice stands well above it.
                if (level < floor * 2.5) floor += (level - floor) * 0.01;
                loud = level > Math.max(floor * 3, 450) ? loud + 1 : Math.max(0, loud - 1);
                if (loud >= 5 && System.currentTimeMillis() >= quietUntil) {
                    loud = 0;
                    quietUntil = Long.MAX_VALUE; // until this hearing ends
                    if (!feedable) { handOver = true; break; }
                    main.post(this::hearVoice);
                }
            }
        } catch (Exception e) {
            main.post(() -> later(10_000));
        } finally {
            if (mic != null) {
                try { mic.stop(); } catch (Exception ignored) {}
                mic.release();
            }
            if (loop == Thread.currentThread()) loop = null;
        }
        // Older Android: the recognizer needs the microphone itself, so it gets it now.
        if (handOver) main.post(this::hearVoice);
    }

    private void keep(byte[] frame, int n) {
        int first = Math.min(n, PREROLL - ringAt);
        System.arraycopy(frame, 0, ring, ringAt, first);
        if (first < n) System.arraycopy(frame, first, ring, 0, n - first);
        ringAt = (ringAt + n) % PREROLL;
        if (first < n || ringAt == 0) ringFull = true;
    }

    private void writeRing(OutputStream out) throws IOException {
        if (ringFull) out.write(ring, ringAt, PREROLL - ringAt);
        out.write(ring, 0, ringAt);
        ringAt = 0;
        ringFull = false;
    }

    private static double level(byte[] frame, int n) {
        long sum = 0;
        for (int i = 0; i + 1 < n; i += 2) {
            int sample = (short) ((frame[i] & 0xff) | (frame[i + 1] << 8));
            sum += (long) sample * sample;
        }
        return Math.sqrt(sum / Math.max(1.0, n / 2.0));
    }

    // ---------- hearing the words ----------

    private void hearVoice() {
        if (paused || !screenOn || recognizer != null) { quietUntil = 0; begin(); return; }
        boolean onPhone = Build.VERSION.SDK_INT >= 31 && SpeechRecognizer.isOnDeviceRecognitionAvailable(this);
        try {
            recognizer = onPhone ? SpeechRecognizer.createOnDeviceSpeechRecognizer(this) : SpeechRecognizer.createSpeechRecognizer(this);
        } catch (Exception e) {
            finishHearing(null, true);
            return;
        }
        recognizer.setRecognitionListener(new RecognitionListener() {
            @Override public void onReadyForSpeech(Bundle b) {}
            @Override public void onBeginningOfSpeech() {}
            @Override public void onRmsChanged(float db) {}
            @Override public void onBufferReceived(byte[] buffer) {}
            @Override public void onEndOfSpeech() {}
            @Override public void onEvent(int type, Bundle b) {}
            @Override public void onPartialResults(Bundle b) {}
            @Override public void onResults(Bundle b) {
                ArrayList<String> texts = b.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                String command = null;
                if (texts != null) for (String text : texts) if ((command = command(text)) != null) break;
                finishHearing(command, false);
            }
            @Override public void onError(int error) {
                if (error == SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS) { stopSelf(); return; }
                boolean quiet = error == SpeechRecognizer.ERROR_NO_MATCH || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT;
                finishHearing(null, !quiet);
            }
        });
        Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE, "pt-BR")
                .putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 3)
                .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true)
                .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, 1000);
        if (feedable) {
            try {
                ParcelFileDescriptor[] ends = ParcelFileDescriptor.createPipe();
                pipeRead = ends[0];
                intent.putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE, ends[0])
                        .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_CHANNEL_COUNT, 1)
                        .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
                        .putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_SAMPLING_RATE, RATE);
                prerollDue = true;
                pipe = new ParcelFileDescriptor.AutoCloseOutputStream(ends[1]);
            } catch (IOException e) {
                feedable = false;
                finishHearing(null, true);
                return;
            }
        }
        main.postDelayed(tooLong, LONGEST_MS);
        try {
            recognizer.startListening(intent);
        } catch (Exception e) {
            finishHearing(null, true);
        }
    }

    private void stopRecognizer() {
        main.removeCallbacks(tooLong);
        if (recognizer != null) {
            try { recognizer.destroy(); } catch (Exception ignored) {}
            recognizer = null;
        }
        OutputStream out = pipe;
        pipe = null;
        if (out != null) try { out.close(); } catch (IOException ignored) {}
        if (pipeRead != null) try { pipeRead.close(); } catch (IOException ignored) {}
        pipeRead = null;
    }

    /** A hearing is over: Aureola was called (command), or back to the steady recording. */
    private void finishHearing(String command, boolean failed) {
        stopRecognizer();
        if (failed) {
            failures++;
            // Feeding our recording does not work on this phone: the recognizer takes the microphone itself.
            if (feedable && failures >= 3) { feedable = false; failures = 1; }
        } else {
            failures = 0;
        }
        if (command != null) { open(command); return; }
        long wait = failed ? Math.min(60_000, 1000L * failures * failures) : 1200;
        quietUntil = System.currentTimeMillis() + wait;
        begin();
    }

    /** The words after Aureola's name, when the words start with it (else null). */
    private static String command(String text) {
        String said = text.toLowerCase(Locale.ROOT).trim();
        for (String name : NAMES) {
            int at = said.indexOf(name);
            // The name near the start ("Aureola, …", "ei Aureola …"), not in the middle of a sentence.
            if (at >= 0 && at <= 8) return said.substring(at + name.length()).replaceFirst("^[\\s,.!?]+", "");
        }
        return null;
    }

    private void open(String command) {
        paused = true;
        end();
        Intent intent = new Intent(this, VoiceActivity.class)
                .putExtra(VoiceActivity.EXTRA_COMMAND, command)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        try {
            AureolaAccess access = AureolaAccess.instance;
            if (access != null) { access.startActivity(intent); return; }
            if (Settings.canDrawOverlays(this)) { startActivity(intent); return; }
        } catch (Exception ignored) {}
        paused = false;
        quietUntil = System.currentTimeMillis() + 1500;
        begin();
    }
}
