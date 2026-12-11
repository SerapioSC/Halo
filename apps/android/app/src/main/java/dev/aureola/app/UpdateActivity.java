package dev.aureola.app;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.TypedValue;
import android.view.Gravity;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.InputStream;
import java.io.OutputStream;
import java.util.concurrent.TimeUnit;

import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.Response;

/**
 * "Atualizar" in the chat's menu: fetches the newest app from the PC (Aureola keeps it next to
 * Aureola.exe), installs it over this one, and opens Aureola again. Android asks once to allow Aureola to
 * install apps; later updates go through by themselves.
 */
public class UpdateActivity extends Activity {
    private final Handler main = new Handler(Looper.getMainLooper());
    private TextView status;
    private boolean started;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        page.setGravity(Gravity.CENTER);
        page.setBackgroundColor(Color.parseColor("#050506"));
        RingView ring = new RingView(this);
        ring.setMood(RingView.Mood.THINKING);
        int size = Math.round(TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, 160, getResources().getDisplayMetrics()));
        page.addView(ring, new LinearLayout.LayoutParams(size, size));
        status = new TextView(this);
        status.setTextColor(Color.parseColor("#F6EFE1"));
        status.setTextSize(TypedValue.COMPLEX_UNIT_SP, 17);
        status.setGravity(Gravity.CENTER);
        status.setPadding(48, 24, 48, 0);
        page.addView(status);
        setContentView(page);
        getWindow().setStatusBarColor(Color.parseColor("#050506"));
        getWindow().setNavigationBarColor(Color.parseColor("#050506"));
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (started) return;
        if (Prefs.token(this) == null) {
            status.setText("Conecte ao PC primeiro, em Controle do celular.");
            return;
        }
        if (!getPackageManager().canRequestPackageInstalls()) {
            status.setText("Permita que a Auréola instale a atualização (só desta vez) e volte aqui.");
            main.postDelayed(() -> startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:" + getPackageName()))), 1200);
            return;
        }
        started = true;
        status.setText("Baixando a nova versão do PC…");
        new Thread(this::update).start();
    }

    private void update() {
        try {
            OkHttpClient http = new OkHttpClient.Builder().connectTimeout(20, TimeUnit.SECONDS).readTimeout(2, TimeUnit.MINUTES).build();
            Request request = new Request.Builder().url(Prefs.base(this) + "/api/app/apk")
                    .header("Authorization", "Bearer " + Prefs.token(this)).build();
            PackageInstaller installer = getPackageManager().getPackageInstaller();
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(getPackageName());
            if (Build.VERSION.SDK_INT >= 31) params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
            int id = installer.createSession(params);
            try (PackageInstaller.Session session = installer.openSession(id)) {
                try (Response response = http.newCall(request).execute()) {
                    if (!response.isSuccessful() || response.body() == null) throw new Exception("o PC não tem a atualização (" + response.code() + ")");
                    long length = response.body().contentLength();
                    try (InputStream in = response.body().byteStream(); OutputStream out = session.openWrite("aureola.apk", 0, length)) {
                        byte[] buffer = new byte[64 * 1024];
                        int read;
                        while ((read = in.read(buffer)) > 0) out.write(buffer, 0, read);
                        session.fsync(out);
                    }
                }
                main.post(() -> status.setText("Instalando… a Auréola fecha e abre de novo sozinho."));
                // Open again after the update (see BootReceiver).
                getSharedPreferences("aureola", MODE_PRIVATE).edit().putBoolean("reopen", true).apply();
                Intent done = new Intent(this, UpdateReceiver.class);
                int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
                session.commit(PendingIntent.getBroadcast(this, id, done, flags).getIntentSender());
            }
        } catch (Exception e) {
            String why = e.getMessage() == null ? e.toString() : e.getMessage();
            main.post(() -> status.setText("Não deu para atualizar: " + why));
        }
    }
}
