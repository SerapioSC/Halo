package dev.aureola.app;

import android.Manifest;
import android.app.Activity;
import android.app.NotificationManager;
import android.app.admin.DevicePolicyManager;
import android.content.ComponentName;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.provider.Settings;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import androidx.core.app.NotificationManagerCompat;

import com.google.androidbrowserhelper.trusted.LauncherActivity;

import org.json.JSONObject;

import java.util.concurrent.TimeUnit;

import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;

/** "Controle do celular": connect to the PC once, and allow what Aureola may do on this phone. */
public class SetupActivity extends Activity {
    private static final int NIGHT = Color.parseColor("#050506");
    private static final int SURFACE = Color.parseColor("#13110E");
    private static final int PAPER = Color.parseColor("#F6EFE1");
    private static final int MIST = Color.parseColor("#B0A48E");
    private static final int CYAN = Color.parseColor("#F0C257");
    private static final int GOOD = Color.parseColor("#4ADE80");

    private final Handler main = new Handler(Looper.getMainLooper());
    private LinearLayout list;
    private String pairing;
    private boolean asking;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().setStatusBarColor(NIGHT);
        getWindow().setNavigationBarColor(NIGHT);
        ScrollView scroll = new ScrollView(this);
        scroll.setBackgroundColor(NIGHT);
        list = new LinearLayout(this);
        list.setOrientation(LinearLayout.VERTICAL);
        int pad = dp(20);
        list.setPadding(pad, dp(28), pad, pad);
        scroll.addView(list);
        setContentView(scroll);
    }

    @Override
    protected void onResume() {
        super.onResume();
        draw();
        // The link's state changes by itself; keep the screen honest.
        main.postDelayed(this::refresh, 2000);
    }

    @Override
    protected void onPause() {
        super.onPause();
        main.removeCallbacksAndMessages(null);
    }

    private void refresh() {
        draw();
        main.postDelayed(this::refresh, 2000);
    }

    private void draw() {
        list.removeAllViews();
        text("Controle do celular", 26, PAPER, true, 4);
        text("Libere uma vez o que a Auréola pode fazer aqui. Ele só age quando você pede, no PC ou no app.", 15, MIST, false, 20);

        boolean paired = Prefs.token(this) != null;
        String link = !paired ? (asking ? "Agora clique em “Liberar” na janela da Auréola, no PC." : "Ainda não está conectado.")
                : LinkService.connected ? "Conectado." : "Conectando… (o PC precisa estar ligado, com a Auréola aberto)";
        row("Conectar ao PC", link, paired && LinkService.connected,
                paired ? "Reconectar" : asking ? null : "Conectar", paired ? () -> LinkService.start(this) : this::pair);

        if (Build.VERSION.SDK_INT >= 33) {
            boolean ok = checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED;
            row("Avisos da Auréola", "Respostas, pedidos de permissão e o celular tocando.", ok, "Permitir",
                    () -> requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1));
        }
        row("Ler notificações", "Para a Auréola ler, resumir e limpar as notificações.",
                NotificationManagerCompat.getEnabledListenerPackages(this).contains(getPackageName()), "Abrir",
                () -> open(new Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)));
        row("Arquivos", "Fotos, downloads e documentos: mandar, trazer, organizar.", files(), "Abrir", this::askFiles);
        row("Bateria sem restrições", "Sem isso o celular fecha a Auréola em segundo plano.",
                getSystemService(PowerManager.class).isIgnoringBatteryOptimizations(getPackageName()), "Abrir",
                () -> open(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + getPackageName()))));
        boolean mic = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED;
        row("Microfone", "Para falar com a Auréola (o bloco nas configurações rápidas, ou segure o ícone da Auréola).", mic, "Permitir",
                () -> requestPermissions(new String[] {Manifest.permission.RECORD_AUDIO}, 3));
        boolean ear = EarService.wanted(this);
        row("Chamar pela voz", ear ? "Ligado: diga “Aureola, …” com a tela ligada. Gasta um pouco mais de bateria."
                        : "Diga “Aureola, …” com o celular em qualquer tela. Gasta um pouco mais de bateria.",
                ear && EarService.running, ear ? "Desligar" : "Ligar", () -> {
                    if (!mic) { requestPermissions(new String[] {Manifest.permission.RECORD_AUDIO}, 3); return; }
                    EarService.setWanted(this, !EarService.wanted(this));
                    main.postDelayed(this::draw, 600);
                });
        row("Controlar a tela", "Para a Auréola ver a tela e tocar, digitar e rolar por você (abrir conversas, achar vídeos…). Em Apps instalados, toque em Aureola e ative.",
                Screen.allowed(this), "Abrir", () -> open(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)));
        row("Abrir apps", "Para a Auréola abrir apps quando você pedir (\"sobrepor a outros apps\").",
                Settings.canDrawOverlays(this), "Abrir",
                () -> open(new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:" + getPackageName()))));
        row("Modo silencioso", "Para a Auréola ligar e desligar o silencioso.",
                getSystemService(NotificationManager.class).isNotificationPolicyAccessGranted(), "Abrir",
                () -> open(new Intent(Settings.ACTION_NOTIFICATION_POLICY_ACCESS_SETTINGS)));
        ComponentName admin = new ComponentName(this, AdminReceiver.class);
        row("Bloquear a tela", "Para a Auréola bloquear o celular à distância. Só isso.",
                getSystemService(DevicePolicyManager.class).isAdminActive(admin), "Ativar",
                () -> open(new Intent(DevicePolicyManager.ACTION_ADD_DEVICE_ADMIN)
                        .putExtra(DevicePolicyManager.EXTRA_DEVICE_ADMIN, admin)
                        .putExtra(DevicePolicyManager.EXTRA_ADD_EXPLANATION, "A Auréola usa isso só para bloquear a tela quando você pedir.")));
        if (Build.MANUFACTURER.equalsIgnoreCase("xiaomi") || Build.MANUFACTURER.equalsIgnoreCase("redmi")
                || Build.MANUFACTURER.equalsIgnoreCase("poco")) {
            row("Início automático (Xiaomi)", "Ligue a Auréola na lista, para ele voltar sozinho depois de reiniciar.", null, "Abrir",
                    this::xiaomiAutostart);
        }

        Button go = button("Abrir a Auréola", true);
        go.setOnClickListener(v -> {
            if (Prefs.token(this) != null) LinkService.start(this);
            startActivity(new Intent(this, LauncherActivity.class));
            finish();
        });
        LinearLayout.LayoutParams at = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(52));
        at.topMargin = dp(20);
        list.addView(go, at);
    }

    private boolean files() {
        if (Build.VERSION.SDK_INT >= 30) return Environment.isExternalStorageManager();
        return checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED;
    }

    private void askFiles() {
        if (Build.VERSION.SDK_INT >= 30) {
            open(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:" + getPackageName())));
        } else {
            requestPermissions(new String[] {Manifest.permission.WRITE_EXTERNAL_STORAGE, Manifest.permission.READ_EXTERNAL_STORAGE}, 2);
        }
    }

    private void xiaomiAutostart() {
        Intent intent = new Intent().setComponent(new ComponentName("com.miui.securitycenter",
                "com.miui.permcenter.autostart.AutoStartManagementActivity"));
        try {
            startActivity(intent);
        } catch (Exception e) {
            open(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName())));
        }
    }

    private void open(Intent intent) {
        try {
            startActivity(intent);
        } catch (Exception e) {
            startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName())));
        }
    }

    /** Asks the PC to let this phone in, then waits for "Liberar" there. */
    private void pair() {
        asking = true;
        draw();
        new Thread(() -> {
            OkHttpClient http = new OkHttpClient.Builder().connectTimeout(20, TimeUnit.SECONDS).build();
            String error = null;
            try {
                String name = Build.MODEL + " (controle)";
                Request ask = new Request.Builder().url(Prefs.base(this) + "/api/pair")
                        .post(RequestBody.create(new JSONObject().put("name", name).toString(), MediaType.get("application/json")))
                        .build();
                try (Response response = http.newCall(ask).execute()) {
                    JSONObject body = new JSONObject(response.body().string());
                    if (!response.isSuccessful()) throw new Exception(body.optString("error", "o PC recusou"));
                    pairing = body.getString("id");
                }
                long until = System.currentTimeMillis() + 5 * 60_000;
                while (System.currentTimeMillis() < until) {
                    Thread.sleep(1500);
                    Request poll = new Request.Builder().url(Prefs.base(this) + "/api/pair/" + pairing).build();
                    try (Response response = http.newCall(poll).execute()) {
                        JSONObject body = new JSONObject(response.body().string());
                        String status = body.optString("status");
                        if (status.equals("allowed")) {
                            Prefs.setToken(this, body.getString("token"));
                            LinkService.start(this);
                            break;
                        }
                        if (status.equals("refused")) throw new Exception("o acesso foi recusado no PC");
                    }
                }
                if (Prefs.token(this) == null) error = "o PC não respondeu a tempo";
            } catch (Exception e) {
                error = e.getMessage() != null && e.getMessage().contains("resolve")
                        ? "não achei o PC: o Tailscale está ligado neste celular?" : e.getMessage();
            }
            String shown = error;
            main.post(() -> {
                asking = false;
                draw();
                if (shown != null) text("Não deu para conectar: " + shown, 14, Color.parseColor("#F87171"), false, 0);
            });
        }).start();
    }

    // ---------- drawing ----------

    private void row(String title, String about, Boolean ok, String action, Runnable run) {
        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.HORIZONTAL);
        card.setGravity(Gravity.CENTER_VERTICAL);
        card.setPadding(dp(16), dp(14), dp(12), dp(14));
        GradientDrawable shape = new GradientDrawable();
        shape.setColor(SURFACE);
        shape.setCornerRadius(dp(16));
        card.setBackground(shape);

        LinearLayout words = new LinearLayout(this);
        words.setOrientation(LinearLayout.VERTICAL);
        TextView head = new TextView(this);
        head.setText((ok == null ? "" : ok ? "✓  " : "") + title);
        head.setTextColor(ok != null && ok ? GOOD : PAPER);
        head.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        head.setTypeface(Typeface.DEFAULT_BOLD);
        TextView sub = new TextView(this);
        sub.setText(about);
        sub.setTextColor(MIST);
        sub.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        words.addView(head);
        words.addView(sub);
        card.addView(words, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));

        if (action != null && (ok == null || !ok || title.equals("Conectar ao PC") || title.equals("Chamar pela voz"))) {
            Button button = button(action, false);
            button.setOnClickListener(v -> run.run());
            LinearLayout.LayoutParams at = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(40));
            at.leftMargin = dp(10);
            card.addView(button, at);
        }
        LinearLayout.LayoutParams at = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        at.bottomMargin = dp(10);
        list.addView(card, at);
    }

    private Button button(String label, boolean big) {
        Button button = new Button(this);
        button.setText(label);
        button.setAllCaps(false);
        button.setTextColor(big ? NIGHT : CYAN);
        button.setTextSize(TypedValue.COMPLEX_UNIT_SP, big ? 16 : 14);
        button.setTypeface(Typeface.DEFAULT_BOLD);
        button.setPadding(dp(14), 0, dp(14), 0);
        GradientDrawable shape = new GradientDrawable();
        shape.setColor(big ? CYAN : Color.TRANSPARENT);
        if (!big) shape.setStroke(dp(1), CYAN);
        shape.setCornerRadius(dp(big ? 16 : 12));
        button.setBackground(shape);
        button.setStateListAnimator(null);
        return button;
    }

    private void text(String value, int sp, int color, boolean bold, int below) {
        TextView view = new TextView(this);
        view.setText(value);
        view.setTextColor(color);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        if (bold) view.setTypeface(Typeface.DEFAULT_BOLD);
        LinearLayout.LayoutParams at = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        at.bottomMargin = dp(below);
        list.addView(view, at);
    }

    private int dp(int value) {
        return Math.round(TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, value, getResources().getDisplayMetrics()));
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        draw();
    }
}
