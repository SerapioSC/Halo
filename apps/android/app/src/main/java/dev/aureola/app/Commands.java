package dev.aureola.app;

import android.app.Notification;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.admin.DevicePolicyManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraManager;
import android.media.AudioAttributes;
import android.media.AudioManager;
import android.media.MediaPlayer;
import android.media.MediaScannerConnection;
import android.media.RingtoneManager;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Build;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.os.StatFs;
import android.provider.Settings;
import android.service.notification.StatusBarNotification;

import androidx.core.app.NotificationManagerCompat;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.text.Normalizer;
import java.text.SimpleDateFormat;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Date;
import java.util.List;
import java.util.Locale;

import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.RequestBody;
import okhttp3.Response;

/** What the PC can ask the phone to do. Errors are said in Portuguese, for Aureola to pass on. */
final class Commands {
    private final Context context;
    private final OkHttpClient http;
    private final Handler main = new Handler(Looper.getMainLooper());
    private MediaPlayer ringing;
    private int alarmBefore = -1;
    private final Runnable stopRinging = this::stopRing;

    Commands(Context context, OkHttpClient http) {
        this.context = context;
        this.http = http;
    }

    Object run(String cmd, JSONObject args) throws Exception {
        if (args == null) args = new JSONObject();
        switch (cmd) {
            case "status": return status();
            case "notifications": return notifications(args);
            case "files": return files(args);
            case "receive": return receive(args);
            case "send": return send(args);
            case "control": return control(args);
            case "screen": return Screen.run(args);
            default: throw new IllegalArgumentException("pedido desconhecido: " + cmd + " (atualize o app do celular)");
        }
    }

    // ---------- status ----------

    private JSONObject status() throws Exception {
        BatteryManager battery = context.getSystemService(BatteryManager.class);
        StatFs disk = new StatFs(Environment.getExternalStorageDirectory().getPath());
        JSONObject allowed = new JSONObject()
                .put("read_notifications", canReadNotifications())
                .put("all_files", canUseFiles())
                .put("open_apps", Settings.canDrawOverlays(context))
                .put("silent_mode", context.getSystemService(NotificationManager.class).isNotificationPolicyAccessGranted())
                .put("lock_screen", admin().isAdminActive(adminName()))
                .put("control_screen", Screen.allowed(context));
        return new JSONObject()
                .put("model", Build.MANUFACTURER + " " + Build.MODEL)
                .put("android", Build.VERSION.RELEASE)
                .put("battery_percent", battery.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY))
                .put("charging", battery.isCharging())
                .put("free_storage_gb", Math.round(disk.getAvailableBytes() / 1e8) / 10.0)
                .put("allowed", allowed);
    }

    // ---------- notifications ----------

    private boolean canReadNotifications() {
        return NotificationManagerCompat.getEnabledListenerPackages(context).contains(context.getPackageName());
    }

    private NoticeListener listener() {
        NoticeListener listener = NoticeListener.instance;
        if (listener == null || !canReadNotifications()) {
            throw new IllegalStateException("a Auréola não tem acesso às notificações do celular: no app, abra Controle do celular e ligue \"Ler notificações\"");
        }
        return listener;
    }

    private Object notifications(JSONObject args) throws Exception {
        NoticeListener listener = listener();
        StatusBarNotification[] shown = listener.getActiveNotifications();
        if (shown == null) shown = new StatusBarNotification[0];
        String action = args.optString("action", "list");
        if (action.equals("list")) {
            JSONArray list = new JSONArray();
            SimpleDateFormat time = new SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.US);
            for (StatusBarNotification sbn : shown) {
                if (sbn.getPackageName().equals(context.getPackageName())) continue;
                Notification n = sbn.getNotification();
                if ((n.flags & Notification.FLAG_GROUP_SUMMARY) != 0) continue;
                CharSequence title = n.extras.getCharSequence(Notification.EXTRA_TITLE);
                CharSequence text = n.extras.getCharSequence(Notification.EXTRA_BIG_TEXT);
                if (text == null) text = n.extras.getCharSequence(Notification.EXTRA_TEXT);
                list.put(new JSONObject()
                        .put("key", sbn.getKey())
                        .put("app", appName(sbn.getPackageName()))
                        .put("package", sbn.getPackageName())
                        .put("title", title == null ? "" : title.toString())
                        .put("text", text == null ? "" : clip(text.toString(), 500))
                        .put("time", time.format(new Date(sbn.getPostTime())))
                        .put("clearable", sbn.isClearable()));
            }
            return new JSONObject().put("count", list.length()).put("notifications", list);
        }
        if (!action.equals("clear")) throw new IllegalArgumentException("action deve ser list ou clear");
        int cleared = 0;
        if (args.optBoolean("all")) {
            for (StatusBarNotification sbn : shown) if (sbn.isClearable()) cleared++;
            listener.cancelAllNotifications();
        } else if (args.has("keys")) {
            JSONArray keys = args.getJSONArray("keys");
            String[] wanted = new String[keys.length()];
            for (int i = 0; i < keys.length(); i++) wanted[i] = keys.getString(i);
            listener.cancelNotifications(wanted);
            cleared = wanted.length;
        } else if (args.has("app")) {
            String app = plain(args.getString("app"));
            List<String> keys = new ArrayList<>();
            for (StatusBarNotification sbn : shown) {
                boolean match = sbn.getPackageName().equalsIgnoreCase(args.getString("app"))
                        || plain(appName(sbn.getPackageName())).contains(app);
                if (match && sbn.isClearable()) keys.add(sbn.getKey());
            }
            listener.cancelNotifications(keys.toArray(new String[0]));
            cleared = keys.size();
        } else {
            throw new IllegalArgumentException("diga quais limpar: keys, app ou all");
        }
        return new JSONObject().put("cleared", cleared);
    }

    // ---------- files ----------

    private static final File ROOT = Environment.getExternalStorageDirectory();

    private boolean canUseFiles() {
        if (Build.VERSION.SDK_INT >= 30) return Environment.isExternalStorageManager();
        return context.checkSelfPermission(android.Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED;
    }

    private void needFiles() {
        if (!canUseFiles()) {
            throw new IllegalStateException("a Auréola não tem acesso aos arquivos do celular: no app, abra Controle do celular e ligue \"Arquivos\"");
        }
    }

    /** A path inside the phone's storage; never outside it. */
    private static File at(String path) throws IOException {
        String clean = path == null ? "" : path.trim().replace('\\', '/');
        String root = ROOT.getCanonicalPath();
        if (clean.startsWith(root)) clean = clean.substring(root.length());
        if (clean.startsWith("/sdcard")) clean = clean.substring("/sdcard".length());
        File file = new File(ROOT, clean).getCanonicalFile();
        if (!file.getPath().equals(root) && !file.getPath().startsWith(root + "/")) {
            throw new IllegalArgumentException("só dá para usar a memória do celular: " + path);
        }
        return file;
    }

    private static String rel(File file) {
        String root = ROOT.getPath();
        String path = file.getPath();
        return path.startsWith(root + "/") ? path.substring(root.length() + 1) : path.equals(root) ? "" : path;
    }

    private static JSONObject describe(File file) throws Exception {
        SimpleDateFormat time = new SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.US);
        JSONObject entry = new JSONObject()
                .put("name", file.getName())
                .put("path", rel(file))
                .put("folder", file.isDirectory())
                .put("modified", time.format(new Date(file.lastModified())));
        if (file.isFile()) entry.put("size", file.length());
        return entry;
    }

    private Object files(JSONObject args) throws Exception {
        needFiles();
        String action = args.optString("action", "list");
        int limit = Math.max(1, Math.min(200, args.optInt("limit", action.equals("find") ? 30 : 60)));
        switch (action) {
            case "list": {
                File folder = at(args.optString("path", ""));
                File[] inside = folder.listFiles();
                if (inside == null) throw new IllegalArgumentException("não é uma pasta: " + rel(folder));
                Arrays.sort(inside, (a, b) -> Long.compare(b.lastModified(), a.lastModified()));
                JSONArray list = new JSONArray();
                for (File f : inside) {
                    if (list.length() >= limit) break;
                    if (!f.getName().startsWith(".")) list.put(describe(f));
                }
                return new JSONObject().put("folder", rel(folder)).put("total", inside.length).put("entries", list);
            }
            case "find": return find(args, limit);
            case "mkdir": {
                File folder = at(args.getString("path"));
                if (!folder.isDirectory() && !folder.mkdirs()) throw new IOException("não consegui criar " + rel(folder));
                return new JSONObject().put("created", rel(folder));
            }
            case "delete": {
                File file = at(args.getString("path"));
                if (file.equals(ROOT.getCanonicalFile())) throw new IllegalArgumentException("não vou apagar a memória inteira");
                if (!file.exists()) throw new IllegalArgumentException("não existe: " + rel(file));
                int gone = delete(file);
                scan(file);
                return new JSONObject().put("deleted", rel(file)).put("items", gone);
            }
            case "copy": case "move": case "rename": {
                File from = at(args.getString("path"));
                if (!from.exists()) throw new IllegalArgumentException("não existe: " + rel(from));
                String to = args.getString("to");
                File target = action.equals("rename") && !to.contains("/") ? new File(from.getParentFile(), to) : at(to);
                if (target.isDirectory()) target = new File(target, from.getName());
                if (target.exists()) throw new IllegalArgumentException("já existe: " + rel(target));
                File parent = target.getParentFile();
                if (parent != null && !parent.isDirectory()) parent.mkdirs();
                if (action.equals("copy")) {
                    if (from.isDirectory()) throw new IllegalArgumentException("copio só arquivos, não pastas");
                    try (InputStream in = new FileInputStream(from); OutputStream out = new FileOutputStream(target)) { pipe(in, out); }
                } else if (!from.renameTo(target)) {
                    throw new IOException("não consegui mover " + rel(from));
                }
                scan(from);
                scan(target);
                return new JSONObject().put(action.equals("copy") ? "copied_to" : "now_at", rel(target));
            }
            default: throw new IllegalArgumentException("action desconhecida: " + action);
        }
    }

    private Object find(JSONObject args, int limit) throws Exception {
        File base = at(args.optString("path", ""));
        String query = plain(args.optString("query", ""));
        String kind = args.optString("kind", "any");
        double hours = args.optDouble("since_hours", 0);
        long since = hours > 0 ? System.currentTimeMillis() - (long) (hours * 3600_000) : 0;
        List<File> found = new ArrayList<>();
        ArrayDeque<File> folders = new ArrayDeque<>();
        folders.add(base);
        int seen = 0;
        while (!folders.isEmpty() && seen < 60_000) {
            File folder = folders.poll();
            File[] inside = folder.listFiles();
            if (inside == null) continue;
            for (File f : inside) {
                seen++;
                String name = f.getName();
                if (name.startsWith(".")) continue;
                if (f.isDirectory()) {
                    // The apps' own data is not the user's files.
                    if (!(folder.equals(ROOT) && name.equals("Android"))) folders.add(f);
                    continue;
                }
                if (since > 0 && f.lastModified() < since) continue;
                if (!query.isEmpty() && !plain(name).contains(query)) continue;
                if (!kind.equals("any") && !kind.equals(kindOf(name))) continue;
                found.add(f);
            }
        }
        found.sort((a, b) -> Long.compare(b.lastModified(), a.lastModified()));
        JSONArray list = new JSONArray();
        for (File f : found) {
            if (list.length() >= limit) break;
            list.put(describe(f));
        }
        return new JSONObject().put("found", found.size()).put("files", list);
    }

    private static String kindOf(String name) {
        String ext = name.contains(".") ? name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT) : "";
        switch (ext) {
            case "jpg": case "jpeg": case "png": case "webp": case "heic": case "heif": case "gif": case "bmp": case "dng": return "image";
            case "mp4": case "mkv": case "mov": case "3gp": case "webm": case "avi": return "video";
            case "mp3": case "m4a": case "aac": case "ogg": case "opus": case "wav": case "flac": case "amr": return "audio";
            case "pdf": case "doc": case "docx": case "xls": case "xlsx": case "ppt": case "pptx": case "txt": case "odt": case "csv": case "md": case "epub": return "document";
            default: return "other";
        }
    }

    private int delete(File file) throws IOException {
        int count = 0;
        File[] inside = file.isDirectory() ? file.listFiles() : null;
        if (inside != null) for (File f : inside) count += delete(f);
        if (!file.delete()) throw new IOException("não consegui apagar " + rel(file));
        return count + 1;
    }

    private void scan(File file) {
        MediaScannerConnection.scanFile(context, new String[] {file.getPath()}, null, null);
    }

    /** A file from the PC: saved in Pictures/Aureola (images, videos), Download/Aureola, or the folder asked. */
    private Object receive(JSONObject args) throws Exception {
        needFiles();
        String name = new File(args.getString("name")).getName();
        String folderArg = args.optString("folder", "");
        File folder;
        if (!folderArg.isEmpty() && !folderArg.equals("null")) folder = at(folderArg);
        else {
            String kind = kindOf(name);
            folder = new File(ROOT, kind.equals("image") || kind.equals("video") ? "Pictures/Aureola" : "Download/Aureola");
        }
        if (!folder.isDirectory() && !folder.mkdirs()) throw new IOException("não consegui criar " + rel(folder));
        File target = freeName(folder, name);
        Request request = new Request.Builder()
                .url(Prefs.base(context) + "/api/link/blob/" + args.getString("id"))
                .header("Authorization", "Bearer " + Prefs.token(context))
                .build();
        try (Response response = http.newCall(request).execute()) {
            if (!response.isSuccessful() || response.body() == null) throw new IOException("o PC não entregou o arquivo (" + response.code() + ")");
            try (InputStream in = response.body().byteStream(); OutputStream out = new FileOutputStream(target)) { pipe(in, out); }
        }
        scan(target);
        return new JSONObject().put("saved_to", rel(target)).put("size", target.length());
    }

    /** A file to the PC. */
    private Object send(JSONObject args) throws Exception {
        needFiles();
        File file = at(args.getString("path"));
        if (!file.isFile()) throw new IllegalArgumentException("não é um arquivo: " + rel(file));
        Request request = new Request.Builder()
                .url(Prefs.base(context) + "/api/link/blob/" + args.getString("id"))
                .header("Authorization", "Bearer " + Prefs.token(context))
                .post(RequestBody.create(file, MediaType.get("application/octet-stream")))
                .build();
        try (Response response = http.newCall(request).execute()) {
            if (!response.isSuccessful()) throw new IOException("o PC não aceitou o arquivo (" + response.code() + ")");
        }
        return new JSONObject().put("name", file.getName()).put("size", file.length());
    }

    private static File freeName(File folder, String name) {
        File first = new File(folder, name);
        if (!first.exists()) return first;
        int dot = name.lastIndexOf('.');
        String stem = dot > 0 ? name.substring(0, dot) : name;
        String ext = dot > 0 ? name.substring(dot) : "";
        for (int n = 2; ; n++) {
            File f = new File(folder, stem + " (" + n + ")" + ext);
            if (!f.exists()) return f;
        }
    }

    private static void pipe(InputStream in, OutputStream out) throws IOException {
        byte[] buffer = new byte[64 * 1024];
        int read;
        while ((read = in.read(buffer)) > 0) out.write(buffer, 0, read);
    }

    // ---------- control ----------

    private Object control(JSONObject args) throws Exception {
        String action = args.optString("action");
        switch (action) {
            case "torch": {
                CameraManager cameras = context.getSystemService(CameraManager.class);
                boolean on = args.optBoolean("on", true);
                for (String id : cameras.getCameraIdList()) {
                    Boolean flash = cameras.getCameraCharacteristics(id).get(CameraCharacteristics.FLASH_INFO_AVAILABLE);
                    if (Boolean.TRUE.equals(flash)) {
                        cameras.setTorchMode(id, on);
                        return new JSONObject().put("torch", on);
                    }
                }
                throw new IllegalStateException("este celular não tem lanterna");
            }
            case "volume": {
                AudioManager audio = context.getSystemService(AudioManager.class);
                int stream = stream(args.optString("stream", "media"));
                int max = audio.getStreamMaxVolume(stream);
                if (args.has("level") && !args.isNull("level")) {
                    int level = Math.max(0, Math.min(100, args.getInt("level")));
                    audio.setStreamVolume(stream, Math.round(level / 100f * max), 0);
                }
                return new JSONObject().put("stream", args.optString("stream", "media"))
                        .put("level", Math.round(audio.getStreamVolume(stream) * 100f / max));
            }
            case "ringer": {
                AudioManager audio = context.getSystemService(AudioManager.class);
                String mode = args.optString("mode", "normal");
                if (!context.getSystemService(NotificationManager.class).isNotificationPolicyAccessGranted()) {
                    throw new IllegalStateException("a Auréola não pode mudar o modo silencioso: no app, abra Controle do celular e ligue \"Modo silencioso\"");
                }
                audio.setRingerMode(mode.equals("silent") ? AudioManager.RINGER_MODE_SILENT
                        : mode.equals("vibrate") ? AudioManager.RINGER_MODE_VIBRATE : AudioManager.RINGER_MODE_NORMAL);
                return new JSONObject().put("ringer", mode);
            }
            case "apps": {
                String query = plain(args.optString("query", ""));
                JSONArray list = new JSONArray();
                for (ResolveInfo app : launchable()) {
                    String label = app.loadLabel(context.getPackageManager()).toString();
                    if (!query.isEmpty() && !plain(label).contains(query) && !app.activityInfo.packageName.contains(query)) continue;
                    list.put(new JSONObject().put("name", label).put("package", app.activityInfo.packageName));
                    if (list.length() >= 80) break;
                }
                return new JSONObject().put("apps", list);
            }
            case "open_app": return openApp(args.optString("app"));
            case "alarm": {
                Intent alarm = new Intent(android.provider.AlarmClock.ACTION_SET_ALARM)
                        .putExtra(android.provider.AlarmClock.EXTRA_HOUR, args.getInt("hour"))
                        .putExtra(android.provider.AlarmClock.EXTRA_MINUTES, args.optInt("minute", 0))
                        .putExtra(android.provider.AlarmClock.EXTRA_SKIP_UI, true);
                if (args.has("label")) alarm.putExtra(android.provider.AlarmClock.EXTRA_MESSAGE, args.getString("label"));
                JSONArray days = args.optJSONArray("days");
                if (days != null && days.length() > 0) {
                    ArrayList<Integer> list = new ArrayList<>();
                    for (int i = 0; i < days.length(); i++) list.add(days.getInt(i));
                    alarm.putExtra(android.provider.AlarmClock.EXTRA_DAYS, list);
                }
                String how = launch(alarm, "Alarme");
                return new JSONObject().put("alarm", String.format(Locale.US, "%02d:%02d", args.getInt("hour"), args.optInt("minute", 0))).put("how", how);
            }
            case "timer": {
                Intent timer = new Intent(android.provider.AlarmClock.ACTION_SET_TIMER)
                        .putExtra(android.provider.AlarmClock.EXTRA_LENGTH, args.getInt("seconds"))
                        .putExtra(android.provider.AlarmClock.EXTRA_SKIP_UI, true);
                if (args.has("label")) timer.putExtra(android.provider.AlarmClock.EXTRA_MESSAGE, args.getString("label"));
                return new JSONObject().put("timer_seconds", args.getInt("seconds")).put("how", launch(timer, "Timer"));
            }
            case "ring": {
                int seconds = Math.max(5, Math.min(300, args.optInt("seconds", 30)));
                main.post(() -> ring(seconds));
                return new JSONObject().put("ringing_for_seconds", seconds);
            }
            case "stop_ring": {
                main.post(this::stopRing);
                return new JSONObject().put("ringing", false);
            }
            case "lock": {
                if (!admin().isAdminActive(adminName())) {
                    throw new IllegalStateException("a Auréola não pode bloquear a tela: no app, abra Controle do celular e ligue \"Bloquear a tela\"");
                }
                admin().lockNow();
                return new JSONObject().put("locked", true);
            }
            default: throw new IllegalArgumentException("action desconhecida: " + action);
        }
    }

    private static int stream(String name) {
        switch (name) {
            case "ring": return AudioManager.STREAM_RING;
            case "alarm": return AudioManager.STREAM_ALARM;
            case "notification": return AudioManager.STREAM_NOTIFICATION;
            default: return AudioManager.STREAM_MUSIC;
        }
    }

    private List<ResolveInfo> launchable() {
        Intent main = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
        List<ResolveInfo> apps = context.getPackageManager().queryIntentActivities(main, 0);
        apps.sort((a, b) -> a.loadLabel(context.getPackageManager()).toString()
                .compareToIgnoreCase(b.loadLabel(context.getPackageManager()).toString()));
        return apps;
    }

    private Object openApp(String wanted) throws Exception {
        String want = plain(wanted);
        if (want.isEmpty()) throw new IllegalArgumentException("diga qual app");
        ResolveInfo best = null;
        int bestScore = 0;
        for (ResolveInfo app : launchable()) {
            String label = plain(app.loadLabel(context.getPackageManager()).toString());
            String pkg = app.activityInfo.packageName.toLowerCase(Locale.ROOT);
            int score = label.equals(want) || pkg.equals(want) ? 3 : label.startsWith(want) ? 2 : label.contains(want) || pkg.contains(want) ? 1 : 0;
            if (score > bestScore) { best = app; bestScore = score; }
        }
        if (best == null) throw new IllegalArgumentException("não achei o app \"" + wanted + "\" (veja a lista com action apps)");
        String label = best.loadLabel(context.getPackageManager()).toString();
        Intent intent = context.getPackageManager().getLaunchIntentForPackage(best.activityInfo.packageName);
        if (intent == null) throw new IllegalStateException(label + " não abre por fora");
        String how = launch(intent, "Abrir " + label);
        return new JSONObject().put("opened", how.equals("done")).put("app", label).put("how", how);
    }

    /**
     * Opens a screen of another app. Android lets a background app do it only with "Controlar a
     * tela" or "Abrir apps" on; without them, a notice to tap does it.
     */
    private String launch(Intent intent, String title) {
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        AureolaAccess access = AureolaAccess.instance;
        try {
            if (access != null) { access.startActivity(intent); return "done"; }
            if (Settings.canDrawOverlays(context)) { context.startActivity(intent); return "done"; }
        } catch (android.content.ActivityNotFoundException e) {
            throw new IllegalStateException("nenhum app do celular faz isso");
        }
        PendingIntent tap = PendingIntent.getActivity(context, title.hashCode(), intent, PendingIntent.FLAG_IMMUTABLE);
        alert(title.hashCode(), title, "Toque para concluir (a Auréola pediu)", tap);
        return "shown a notice to tap: turn on \"Controlar a tela\" in the app to do it directly";
    }

    private void ring(int seconds) {
        stopRing();
        AudioManager audio = context.getSystemService(AudioManager.class);
        alarmBefore = audio.getStreamVolume(AudioManager.STREAM_ALARM);
        audio.setStreamVolume(AudioManager.STREAM_ALARM, audio.getStreamMaxVolume(AudioManager.STREAM_ALARM), 0);
        Uri sound = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM);
        if (sound == null) sound = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE);
        try {
            ringing = new MediaPlayer();
            ringing.setAudioAttributes(new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_ALARM)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                    .build());
            ringing.setDataSource(context, sound);
            ringing.setLooping(true);
            ringing.prepare();
            ringing.start();
        } catch (Exception e) {
            stopRing();
            return;
        }
        Intent stop = new Intent(context, LinkService.class).setAction(LinkService.ACTION_STOP_RING);
        PendingIntent tap = PendingIntent.getService(context, 7, stop, PendingIntent.FLAG_IMMUTABLE);
        alert(7, "A Auréola está tocando o celular", "Toque para parar", tap);
        main.postDelayed(stopRinging, seconds * 1000L);
    }

    void stopRing() {
        main.removeCallbacks(stopRinging);
        if (ringing != null) {
            try { ringing.stop(); } catch (Exception ignored) {}
            ringing.release();
            ringing = null;
        }
        if (alarmBefore >= 0) {
            context.getSystemService(AudioManager.class).setStreamVolume(AudioManager.STREAM_ALARM, alarmBefore, 0);
            alarmBefore = -1;
        }
        context.getSystemService(NotificationManager.class).cancel(7);
    }

    private void alert(int id, String title, String text, PendingIntent tap) {
        Notification notice = new Notification.Builder(context, LinkService.CHANNEL_ALERT)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle(title)
                .setContentText(text)
                .setContentIntent(tap)
                .setAutoCancel(true)
                .build();
        context.getSystemService(NotificationManager.class).notify(id, notice);
    }

    // ---------- helpers ----------

    private DevicePolicyManager admin() {
        return context.getSystemService(DevicePolicyManager.class);
    }

    private ComponentName adminName() {
        return new ComponentName(context, AdminReceiver.class);
    }

    private String appName(String pkg) {
        try {
            PackageManager pm = context.getPackageManager();
            ApplicationInfo info = pm.getApplicationInfo(pkg, 0);
            return pm.getApplicationLabel(info).toString();
        } catch (Exception e) {
            return pkg;
        }
    }

    /** Lower case, no accents: "Câmera" finds "camera". */
    static String plain(String text) {
        String decomposed = Normalizer.normalize(text == null ? "" : text, Normalizer.Form.NFD);
        return decomposed.replaceAll("\\p{M}", "").toLowerCase(Locale.ROOT).trim();
    }

    private static String clip(String text, int max) {
        return text.length() <= max ? text : text.substring(0, max - 1) + "…";
    }
}
