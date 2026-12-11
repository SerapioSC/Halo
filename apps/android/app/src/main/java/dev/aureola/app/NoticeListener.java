package dev.aureola.app;

import android.service.notification.NotificationListenerService;

/** Lets Aureola read and clear the phone's notifications (once allowed in the phone's settings). */
public class NoticeListener extends NotificationListenerService {
    static volatile NoticeListener instance;

    @Override
    public void onListenerConnected() {
        instance = this;
    }

    @Override
    public void onListenerDisconnected() {
        if (instance == this) instance = null;
    }
}
