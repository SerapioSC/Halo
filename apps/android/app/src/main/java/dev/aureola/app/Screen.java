package dev.aureola.app;

import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.GestureDescription;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Path;
import android.graphics.Rect;
import android.net.Uri;
import android.os.Bundle;
import android.util.DisplayMetrics;
import android.view.accessibility.AccessibilityNodeInfo;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Sees the phone's screen and acts on it, for the PC's `phone_screen` tool. */
final class Screen {
    private Screen() {}

    /** The elements of the last read; an element's id is its place here, plus one. */
    private static final List<AccessibilityNodeInfo> seen = new ArrayList<>();
    private static final int MOST = 180;

    static boolean allowed(Context context) {
        String on = android.provider.Settings.Secure.getString(context.getContentResolver(),
                android.provider.Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES);
        return on != null && on.contains(context.getPackageName() + "/");
    }

    private static AureolaAccess service() {
        AureolaAccess service = AureolaAccess.instance;
        if (service == null) {
            throw new IllegalStateException("a Auréola não pode mexer na tela: no app, abra Controle do celular e ligue \"Controlar a tela\"");
        }
        return service;
    }

    static synchronized JSONObject run(JSONObject args) throws Exception {
        String action = args.optString("action", "read");
        AureolaAccess service = service();
        String did;
        switch (action) {
            case "read": return read(service);
            case "tap": case "long_press": {
                boolean longPress = action.equals("long_press");
                if (args.has("id")) {
                    AccessibilityNodeInfo node = node(args.getInt("id"));
                    if (!longPress && click(node, AccessibilityNodeInfo.ACTION_CLICK)) { did = "tapped"; break; }
                    if (longPress && click(node, AccessibilityNodeInfo.ACTION_LONG_CLICK)) { did = "long-pressed"; break; }
                    Rect r = new Rect();
                    node.getBoundsInScreen(r);
                    press(service, r.centerX(), r.centerY(), longPress ? 800 : 60);
                } else {
                    press(service, args.getInt("x"), args.getInt("y"), longPress ? 800 : 60);
                }
                did = longPress ? "long-pressed" : "tapped";
                break;
            }
            case "type": {
                AccessibilityNodeInfo field = args.has("id") ? node(args.getInt("id")) : focusedField(service);
                if (field == null) throw new IllegalStateException("não achei um campo de texto: toque nele antes (tap) ou diga o id");
                if (!field.isFocused()) field.performAction(AccessibilityNodeInfo.ACTION_CLICK);
                Bundle text = new Bundle();
                text.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, args.getString("text"));
                if (!field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, text)) throw new IllegalStateException("o campo não aceitou o texto");
                did = "typed";
                break;
            }
            case "scroll": {
                String direction = args.optString("direction", "down");
                boolean forward = direction.equals("down") || direction.equals("right");
                AccessibilityNodeInfo list = args.has("id") ? node(args.getInt("id")) : null;
                if (list != null && list.performAction(forward ? AccessibilityNodeInfo.ACTION_SCROLL_FORWARD : AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD)) {
                    did = "scrolled";
                    break;
                }
                DisplayMetrics size = service.getResources().getDisplayMetrics();
                int w = size.widthPixels, h = size.heightPixels;
                switch (direction) {
                    case "up": swipe(service, w / 2, h * 3 / 10, w / 2, h * 7 / 10, 350); break;
                    case "left": swipe(service, w * 2 / 10, h / 2, w * 8 / 10, h / 2, 300); break;
                    case "right": swipe(service, w * 8 / 10, h / 2, w * 2 / 10, h / 2, 300); break;
                    default: swipe(service, w / 2, h * 7 / 10, w / 2, h * 3 / 10, 350);
                }
                did = "scrolled";
                break;
            }
            case "swipe":
                swipe(service, args.getInt("x1"), args.getInt("y1"), args.getInt("x2"), args.getInt("y2"), 350);
                did = "swiped";
                break;
            case "key": {
                String key = args.optString("key", "back");
                int global;
                switch (key) {
                    case "home": global = AccessibilityService.GLOBAL_ACTION_HOME; break;
                    case "recents": global = AccessibilityService.GLOBAL_ACTION_RECENTS; break;
                    case "notifications": global = AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS; break;
                    case "quick_settings": global = AccessibilityService.GLOBAL_ACTION_QUICK_SETTINGS; break;
                    case "lock": global = AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN; break;
                    default: global = AccessibilityService.GLOBAL_ACTION_BACK;
                }
                if (!service.performGlobalAction(global)) throw new IllegalStateException("o celular não aceitou a tecla " + key);
                did = "pressed " + key;
                break;
            }
            case "open": {
                Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(args.getString("url"))).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                service.startActivity(intent);
                did = "opened";
                break;
            }
            default: throw new IllegalArgumentException("action desconhecida: " + action);
        }
        // Let the screen settle, then say what it shows now.
        Thread.sleep(action.equals("open") ? 2000 : 900);
        return read(service).put("did", did);
    }

    private static AccessibilityNodeInfo node(int id) {
        if (id < 1 || id > seen.size()) throw new IllegalArgumentException("não existe o elemento " + id + ": leia a tela de novo (read)");
        AccessibilityNodeInfo node = seen.get(id - 1);
        if (!node.refresh()) throw new IllegalStateException("o elemento " + id + " sumiu da tela: leia de novo (read)");
        return node;
    }

    /** Clicks the element or the first of its parents that takes clicks. */
    private static boolean click(AccessibilityNodeInfo node, int action) {
        for (AccessibilityNodeInfo n = node; n != null; n = n.getParent()) {
            boolean takes = action == AccessibilityNodeInfo.ACTION_CLICK ? n.isClickable() : n.isLongClickable();
            if (takes) return n.performAction(action);
        }
        return false;
    }

    private static AccessibilityNodeInfo focusedField(AureolaAccess service) {
        AccessibilityNodeInfo root = service.getRootInActiveWindow();
        if (root == null) return null;
        AccessibilityNodeInfo focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (focused != null && focused.isEditable()) return focused;
        for (AccessibilityNodeInfo node : seen) if (node.refresh() && node.isEditable()) return node;
        return null;
    }

    private static void press(AureolaAccess service, int x, int y, long ms) throws Exception {
        Path path = new Path();
        path.moveTo(x, y);
        gesture(service, path, ms);
    }

    private static void swipe(AureolaAccess service, int x1, int y1, int x2, int y2, long ms) throws Exception {
        Path path = new Path();
        path.moveTo(x1, y1);
        path.lineTo(x2, y2);
        gesture(service, path, ms);
    }

    private static void gesture(AureolaAccess service, Path path, long ms) throws Exception {
        GestureDescription gesture = new GestureDescription.Builder()
                .addStroke(new GestureDescription.StrokeDescription(path, 0, ms))
                .build();
        CountDownLatch done = new CountDownLatch(1);
        boolean[] ok = {false};
        service.dispatchGesture(gesture, new AccessibilityService.GestureResultCallback() {
            @Override public void onCompleted(GestureDescription g) { ok[0] = true; done.countDown(); }
            @Override public void onCancelled(GestureDescription g) { done.countDown(); }
        }, null);
        done.await(ms + 3000, TimeUnit.MILLISECONDS);
        if (!ok[0]) throw new IllegalStateException("o toque não foi feito (a tela mudou no meio?)");
    }

    /** What the screen shows: the app, and its elements worth acting on or reading. */
    private static JSONObject read(AureolaAccess service) throws Exception {
        AccessibilityNodeInfo root = service.getRootInActiveWindow();
        for (int i = 0; i < 10 && root == null; i++) { Thread.sleep(200); root = service.getRootInActiveWindow(); }
        if (root == null) throw new IllegalStateException("não consegui ler a tela (ela está bloqueada?)");
        seen.clear();
        JSONArray elements = new JSONArray();
        walk(root, elements, 0);
        String pkg = root.getPackageName() == null ? "" : root.getPackageName().toString();
        String app = pkg;
        try {
            PackageManager pm = service.getPackageManager();
            app = pm.getApplicationLabel(pm.getApplicationInfo(pkg, 0)).toString();
        } catch (Exception ignored) {}
        DisplayMetrics size = service.getResources().getDisplayMetrics();
        return new JSONObject()
                .put("app", app)
                .put("package", pkg)
                .put("screen", size.widthPixels + "x" + size.heightPixels)
                .put("elements", elements)
                .put("more", elements.length() >= MOST);
    }

    private static void walk(AccessibilityNodeInfo node, JSONArray out, int depth) throws Exception {
        if (node == null || out.length() >= MOST || depth > 40) return;
        if (node.isVisibleToUser()) {
            CharSequence text = node.getText();
            CharSequence desc = node.getContentDescription();
            boolean acts = node.isClickable() || node.isLongClickable() || node.isEditable() || node.isScrollable() || node.isCheckable();
            boolean says = (text != null && text.length() > 0) || (desc != null && desc.length() > 0);
            if (acts || says) {
                seen.add(node);
                Rect r = new Rect();
                node.getBoundsInScreen(r);
                JSONObject e = new JSONObject().put("id", seen.size());
                if (text != null && text.length() > 0) e.put("text", clip(text));
                if (desc != null && desc.length() > 0) e.put("desc", clip(desc));
                String kind = node.getClassName() == null ? "" : node.getClassName().toString();
                e.put("kind", kind.substring(kind.lastIndexOf('.') + 1));
                e.put("at", r.centerX() + "," + r.centerY());
                StringBuilder can = new StringBuilder();
                if (node.isClickable()) can.append("tap ");
                if (node.isEditable()) can.append("type ");
                if (node.isScrollable()) can.append("scroll ");
                if (node.isCheckable()) can.append(node.isChecked() ? "checked " : "unchecked ");
                if (node.isFocused()) can.append("focused ");
                if (can.length() > 0) e.put("can", can.toString().trim());
                out.put(e);
            }
        }
        for (int i = 0; i < node.getChildCount(); i++) walk(node.getChild(i), out, depth + 1);
    }

    private static String clip(CharSequence text) {
        String s = text.toString().replace('\n', ' ');
        return s.length() <= 140 ? s : s.substring(0, 139) + "…";
    }
}
