package dev.aureola.app;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Connects to the PC again after the phone restarts or the app is updated. */
public class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (Prefs.token(context) != null) LinkService.start(context);
        // Just updated from the menu's "Atualizar": open Aureola again.
        android.content.SharedPreferences prefs = context.getSharedPreferences("aureola", Context.MODE_PRIVATE);
        if (Intent.ACTION_MY_PACKAGE_REPLACED.equals(intent.getAction()) && prefs.getBoolean("reopen", false)) {
            prefs.edit().putBoolean("reopen", false).apply();
            try {
                context.startActivity(new Intent(context, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            } catch (Exception ignored) {}
        }
    }
}
