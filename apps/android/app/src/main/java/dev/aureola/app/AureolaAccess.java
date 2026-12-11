package dev.aureola.app;

import android.accessibilityservice.AccessibilityService;
import android.content.Intent;
import android.view.accessibility.AccessibilityEvent;

/**
 * Aureola's hands on the screen (Android's accessibility service, once allowed): reads what is shown
 * and taps, types and scrolls like a person, only when the PC asks (see {@link Screen}).
 */
public class AureolaAccess extends AccessibilityService {
    static volatile AureolaAccess instance;

    @Override
    protected void onServiceConnected() {
        instance = this;
    }

    @Override
    public boolean onUnbind(Intent intent) {
        if (instance == this) instance = null;
        return super.onUnbind(intent);
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {}

    @Override
    public void onInterrupt() {}
}
