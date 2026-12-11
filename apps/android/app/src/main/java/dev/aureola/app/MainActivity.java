package dev.aureola.app;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

import com.google.androidbrowserhelper.trusted.LauncherActivity;

/** The icon: the first time, the setup; then the link to the PC (in the background) and the chat. */
public class MainActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (Prefs.token(this) == null) {
            startActivity(new Intent(this, SetupActivity.class));
        } else {
            LinkService.start(this);
            // Listening for "Aureola" can only start while the app is on screen.
            if (EarService.wanted(this) && !EarService.running) EarService.setWanted(this, true);
            startActivity(new Intent(this, LauncherActivity.class));
        }
        finish();
    }
}
