package io.github.nstbayless.rfe;

import android.content.Context;
import android.content.Intent;
import android.net.wifi.WifiManager;
import android.os.Bundle;

/** The one that Android starts: the main screen. It stays while a game (RfeB) is in front of it. */
public class Rfe extends RfeActivity {
    /** Without it many devices drop what is sent to everybody in the network, as hosts are looked for that way. */
    private WifiManager.MulticastLock everybody;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        // Some launchers start a second one on top of a game, instead of coming back to it.
        if (!isTaskRoot() && Intent.ACTION_MAIN.equals(getIntent().getAction())) {
            twice = true;
            finish();
            return;
        }
        WifiManager wifi = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
        if (wifi != null) {
            everybody = wifi.createMulticastLock("rfe");
            everybody.setReferenceCounted(false);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        if (everybody != null)
            everybody.acquire();
    }

    @Override
    protected void onStop() {
        if (everybody != null)
            everybody.release();
        super.onStop();
    }
}
