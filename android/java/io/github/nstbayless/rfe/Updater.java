package io.github.nstbayless.rfe;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageInstaller;
import android.os.Build;
import android.util.Log;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * Installs another version of this app over it. Android asks the user, unless it is 12 or newer and thinks
 * that it need not; and it ends the app once it is done. It only takes one that is signed with the same key.
 */
class Updater {
    private static final String DONE = "io.github.nstbayless.rfe.INSTALLED";

    private final Activity activity;
    /** What became of it: "wait" until that is known */
    private volatile String answer = "";
    private volatile int session = -1;
    private BroadcastReceiver receiver;

    Updater(Activity activity) {
        this.activity = activity;
    }

    /**
     * From rfe, on any thread:
     * "install" and a file: begins
     * "answer": "wait"; "" if the user did not want to; what begins with ! went wrong
     * "cancel": the user does not want to wait any longer
     */
    String ask(String[] what) {
        switch (what[0]) {
            case "install":
                answer = "wait";
                try {
                    install(new File(what[1]));
                } catch (IOException | RuntimeException e) {
                    Log.w("rfe", "cannot install", e);
                    cancel();
                    answer = "!" + e.getMessage();
                }
                break;
            case "cancel":
                cancel();
                answer = "";
                break;
        }
        return answer;
    }

    private void install(File app) throws IOException {
        listen();
        PackageInstaller installer = activity.getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams how = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        how.setAppPackageName(activity.getPackageName());
        how.setSize(app.length());
        if (Build.VERSION.SDK_INT >= 31)
            how.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
        session = installer.createSession(how);
        try (PackageInstaller.Session open = installer.openSession(session)) {
            try (InputStream in = new FileInputStream(app); OutputStream out = open.openWrite("rfe.apk", 0, app.length())) {
                byte[] part = new byte[1 << 16];
                for (int n; (n = in.read(part)) > 0; )
                    out.write(part, 0, n);
                open.fsync(out);
            }
            // Android adds to it what became of it.
            int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
            Intent done = new Intent(DONE).setPackage(activity.getPackageName());
            open.commit(PendingIntent.getBroadcast(activity, session, done, flags).getIntentSender());
        }
    }

    private synchronized void listen() {
        if (receiver != null)
            return;
        receiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                if (intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1) == session)
                    heard(intent);
            }
        };
        IntentFilter filter = new IntentFilter(DONE);
        if (Build.VERSION.SDK_INT >= 33)
            activity.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
        else
            activity.registerReceiver(receiver, filter);
    }

    private void heard(Intent intent) {
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        switch (status) {
            case PackageInstaller.STATUS_PENDING_USER_ACTION:
                // Android's question; it also leads to the setting that lets rfe install apps.
                Intent question = intent.getParcelableExtra(Intent.EXTRA_INTENT);
                try {
                    activity.startActivity(question);
                } catch (RuntimeException e) {
                    Log.w("rfe", "cannot ask", e);
                    answer = "!" + e.getMessage();
                }
                break;
            case PackageInstaller.STATUS_SUCCESS:
            case PackageInstaller.STATUS_FAILURE_ABORTED:
                answer = "";
                break;
            default:
                String why = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
                Log.w("rfe", "not installed: " + status + " " + why);
                answer = "!" + (why != null ? why : String.valueOf(status));
        }
    }

    private void cancel() {
        int old = session;
        session = -1;
        if (old == -1)
            return;
        try {
            activity.getPackageManager().getPackageInstaller().abandonSession(old);
        } catch (RuntimeException e) {
            // It is over already.
            Log.i("rfe", "no installation to cancel", e);
        }
    }

    void close() {
        if (receiver != null)
            activity.unregisterReceiver(receiver);
        receiver = null;
    }
}
