package io.github.nstbayless.rfe;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;

/** Does nothing: RfeB holds on to it, so that Android neither stops nor freezes the main screen's process during a game. */
public class Keeper extends Service {
    private final IBinder binder = new Binder();

    @Override
    public IBinder onBind(Intent intent) {
        return binder;
    }
}
