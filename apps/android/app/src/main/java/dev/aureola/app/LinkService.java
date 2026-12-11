package dev.aureola.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.Network;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;

import org.json.JSONObject;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.Response;
import okhttp3.WebSocket;
import okhttp3.WebSocketListener;

/**
 * Stays connected to Aureola on the PC (over Tailscale) and does what the PC asks: the phone's
 * notifications, files, flashlight, volume, apps, ringing and locking. Runs in the background with a
 * quiet notification, as Android requires.
 */
public class LinkService extends Service {
    static final String CHANNEL_LINK = "link";
    static final String CHANNEL_ALERT = "alert";
    static final String ACTION_STOP_RING = "dev.aureola.app.STOP_RING";
    static final String ACTION_RECONNECT = "dev.aureola.app.RECONNECT";
    private static final int NOTICE_ID = 1;

    /** Whether the PC is reachable now (for the setup screen). */
    static volatile boolean connected;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService work = Executors.newCachedThreadPool();
    private OkHttpClient http;
    private WebSocket socket;
    private Commands commands;
    private long retry = 2000;
    private boolean stopped;
    private ConnectivityManager.NetworkCallback network;
    private final Runnable reconnect = this::connect;

    static void start(Context context) {
        Intent intent = new Intent(context, LinkService.class).setAction(ACTION_RECONNECT);
        if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent);
        else context.startService(intent);
    }

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(CHANNEL_LINK, "Conexão com o PC", NotificationManager.IMPORTANCE_MIN));
        nm.createNotificationChannel(new NotificationChannel(CHANNEL_ALERT, "Aureola", NotificationManager.IMPORTANCE_HIGH));
        Notification notice = status("Conectando ao PC…");
        if (Build.VERSION.SDK_INT >= 34) startForeground(NOTICE_ID, notice, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        else startForeground(NOTICE_ID, notice);

        http = new OkHttpClient.Builder()
                .pingInterval(30, TimeUnit.SECONDS)
                .connectTimeout(20, TimeUnit.SECONDS)
                .readTimeout(0, TimeUnit.SECONDS)
                .build();
        commands = new Commands(this, http);

        // Back on the network: try now instead of waiting.
        network = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network n) {
                main.post(() -> { if (!connected) { retry = 2000; connect(); } });
            }
        };
        getSystemService(ConnectivityManager.class).registerDefaultNetworkCallback(network);
        connect();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP_RING.equals(intent.getAction())) {
            commands.stopRing();
        } else if (intent != null && ACTION_RECONNECT.equals(intent.getAction()) && !connected) {
            retry = 2000;
            connect();
        }
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        stopped = true;
        connected = false;
        if (socket != null) socket.close(1000, "bye");
        try { getSystemService(ConnectivityManager.class).unregisterNetworkCallback(network); } catch (Exception ignored) {}
        commands.stopRing();
        work.shutdownNow();
        super.onDestroy();
    }

    private void connect() {
        if (stopped) return;
        main.removeCallbacks(reconnect);
        String token = Prefs.token(this);
        if (token == null) {
            show("Abra a Auréola e conecte ao PC");
            return;
        }
        if (socket != null) socket.cancel();
        String url = Prefs.base(this).replace("https://", "wss://") + "/api/link?token=" + token;
        socket = http.newWebSocket(new Request.Builder().url(url).build(), new WebSocketListener() {
            @Override
            public void onOpen(WebSocket ws, Response response) {
                if (ws != socket) return;
                connected = true;
                retry = 2000;
                show("Conectado ao PC");
                try {
                    JSONObject hello = new JSONObject()
                            .put("model", Build.MANUFACTURER + " " + Build.MODEL)
                            .put("android", Build.VERSION.RELEASE);
                    ws.send(new JSONObject().put("hello", hello).toString());
                } catch (Exception ignored) {}
            }

            @Override
            public void onMessage(WebSocket ws, String text) {
                work.execute(() -> answer(ws, text));
            }

            @Override
            public void onClosed(WebSocket ws, int code, String reason) {
                lost(ws, null);
            }

            @Override
            public void onFailure(WebSocket ws, Throwable t, Response response) {
                lost(ws, response);
            }
        });
    }

    private void lost(WebSocket ws, Response response) {
        if (ws != socket) return;
        connected = false;
        if (response != null && response.code() == 401) {
            // Removed on the PC: it must be let in again.
            Prefs.setToken(this, null);
            show("O PC removeu este celular. Abra a Auréola e conecte de novo.");
            return;
        }
        show("Sem conexão com o PC: tentando de novo");
        main.postDelayed(reconnect, retry);
        retry = Math.min(retry * 2, 60_000);
    }

    /** Does one order and sends its answer. */
    private void answer(WebSocket ws, String text) {
        long id = -1;
        JSONObject reply = new JSONObject();
        try {
            JSONObject order = new JSONObject(text);
            id = order.getLong("id");
            Object result = commands.run(order.getString("cmd"), order.optJSONObject("args"));
            reply.put("id", id).put("ok", true).put("result", result == null ? JSONObject.NULL : result);
        } catch (Throwable e) {
            try {
                String message = e.getMessage() == null ? e.toString() : e.getMessage();
                reply.put("id", id).put("ok", false).put("error", message);
            } catch (Exception ignored) {}
        }
        if (id >= 0) ws.send(reply.toString());
    }

    private void show(String text) {
        getSystemService(NotificationManager.class).notify(NOTICE_ID, status(text));
    }

    private Notification status(String text) {
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, SetupActivity.class),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Builder(this, CHANNEL_LINK)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle("Aureola")
                .setContentText(text)
                .setContentIntent(open)
                .setOngoing(true)
                .build();
    }
}
