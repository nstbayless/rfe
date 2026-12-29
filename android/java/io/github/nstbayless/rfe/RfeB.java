package io.github.nstbayless.rfe;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Bundle;
import android.os.IBinder;

/** A game, in another process (AndroidManifest.xml), on top of the main screen */
public class RfeB extends RfeActivity {
    /** The main screen's process, which has the lobby, matters as much to Android as this one meanwhile. */
    private final ServiceConnection keeper = new ServiceConnection() {
        @Override public void onServiceConnected(ComponentName name, IBinder binder) {}
        @Override public void onServiceDisconnected(ComponentName name) {}
    };
    private boolean kept;
    /** Wi-Fi saves power by waiting, which is felt in netplay. */
    private WifiManager.WifiLock quick;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        kept = bindService(new Intent(this, Keeper.class), keeper, Context.BIND_AUTO_CREATE | Context.BIND_IMPORTANT);
        WifiManager wifi = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
        if (wifi != null) {
            int mode = Build.VERSION.SDK_INT >= 29 ? WifiManager.WIFI_MODE_FULL_LOW_LATENCY : WifiManager.WIFI_MODE_FULL_HIGH_PERF;
            quick = wifi.createWifiLock(mode, "rfe");
            quick.setReferenceCounted(false);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        if (quick != null)
            quick.acquire();
    }

    @Override
    protected void onStop() {
        if (quick != null)
            quick.release();
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        if (kept)
            unbindService(keeper);
        super.onDestroy();
    }
}
