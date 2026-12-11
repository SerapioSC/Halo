package dev.aureola.app;

import android.content.Context;
import android.content.SharedPreferences;

/** What the app keeps: the secret the PC gave it when it was let in. */
final class Prefs {
    private Prefs() {}

    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences("aureola", Context.MODE_PRIVATE);
    }

    static String token(Context context) {
        return prefs(context).getString("token", null);
    }

    static void setToken(Context context, String token) {
        prefs(context).edit().putString("token", token).apply();
    }

    /** The PC's address, https://<pc>.<tailnet>.ts.net (no slash at the end). */
    static String base(Context context) {
        String url = context.getString(R.string.launch_url);
        int query = url.indexOf('?');
        if (query >= 0) url = url.substring(0, query);
        return url.endsWith("/") ? url.substring(0, url.length() - 1) : url;
    }
}
