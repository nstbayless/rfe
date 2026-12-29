package io.github.nstbayless.rfe;

import android.Manifest;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.storage.StorageManager;
import android.os.storage.StorageVolume;
import android.provider.DocumentsContract;
import android.provider.Settings;
import android.util.Log;
import java.io.File;

/**
 * Android's own way to choose a folder. It gives an address that only Android can open, but rfe and
 * the cores need files: so this finds the folder's path, and asks for the permission to read there.
 */
class Folders {
    static final int CHOOSE = 5894, ALLOW = 5895;

    private final Activity activity;
    /** What the last question led to: "wait" until it is answered */
    private volatile String answer = "";

    Folders(Activity activity) {
        this.activity = activity;
    }

    /**
     * From rfe, on any thread:
     * "choose", "allow": shows Android's picker, or its question for the permission
     * "answer": "wait"; after "choose" the path, or "" if none was chosen; after "allow" ""
     * "allowed": may rfe read folders? "yes" or "no"
     * What begins with ! went wrong.
     */
    String ask(String[] what) {
        switch (what[0]) {
            case "choose":
                show(() -> activity.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), CHOOSE));
                return "wait";
            case "allow":
                show(this::allow);
                return "wait";
            case "answer":
                return answer;
            default:
                return allowed() ? "yes" : "no";
        }
    }

    private void show(Runnable what) {
        answer = "wait";
        activity.runOnUiThread(() -> {
            try {
                what.run();
            } catch (ActivityNotFoundException e) {
                Log.w("rfe", "this Android has no such screen", e);
                answer = "!none";
            }
        });
    }

    private boolean allowed() {
        return Build.VERSION.SDK_INT >= 30 ? Environment.isExternalStorageManager()
            : activity.checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED;
    }

    private void allow() {
        if (Build.VERSION.SDK_INT < 30) {
            activity.requestPermissions(new String[] {Manifest.permission.READ_EXTERNAL_STORAGE}, ALLOW);
            return;
        }
        try {
            Uri rfe = Uri.fromParts("package", activity.getPackageName(), null);
            activity.startActivityForResult(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, rfe), ALLOW);
        } catch (ActivityNotFoundException e) {
            // The list of all apps
            activity.startActivityForResult(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION), ALLOW);
        }
    }

    /** The permission was given or not: "allowed" tells. */
    void answered() {
        answer = "";
    }

    void chosen(int result, Intent data) {
        if (result != Activity.RESULT_OK || data == null || data.getData() == null) {
            answer = "";
            return;
        }
        String path = null;
        try {
            path = path(data.getData());
        } catch (IllegalArgumentException e) {
            Log.w("rfe", "not a folder: " + data.getData(), e);
        }
        answer = path != null ? path : "!elsewhere";
    }

    /** Null: it is no folder of files on this device, but in the cloud or in another app. */
    private String path(Uri folder) {
        String id = DocumentsContract.getTreeDocumentId(folder);
        int colon = id.indexOf(':');
        String volume = colon < 0 ? id : id.substring(0, colon), rest = colon < 0 ? "" : id.substring(colon + 1);
        if ("com.android.providers.downloads.documents".equals(folder.getAuthority())) {
            if (volume.equals("raw"))
                return rest;
            return volume.equals("downloads") ? Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS).getPath() : null;
        }
        if (!"com.android.externalstorage.documents".equals(folder.getAuthority()))
            return null;
        File root = volume.equals("home") ? Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOCUMENTS)
            : volume.equals("primary") ? Environment.getExternalStorageDirectory() : card(volume);
        return rest.isEmpty() ? root.getPath() : new File(root, rest).getPath();
    }

    /** Where an SD card or a USB drive is */
    private File card(String uuid) {
        if (Build.VERSION.SDK_INT >= 30) {
            for (StorageVolume v : activity.getSystemService(StorageManager.class).getStorageVolumes()) {
                if (uuid.equalsIgnoreCase(v.getUuid()) && v.getDirectory() != null)
                    return v.getDirectory();
            }
        }
        return new File("/storage", uuid);
    }
}
