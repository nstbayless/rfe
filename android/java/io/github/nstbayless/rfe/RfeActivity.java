package io.github.nstbayless.rfe;

import android.app.Presentation;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.hardware.display.DeviceProductInfo;
import android.hardware.display.DisplayManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.system.ErrnoException;
import android.system.Os;
import android.util.Log;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.WindowManager;
import java.io.File;
import org.libsdl.app.SDLActivity;

/**
 * rfe, which SDL starts in its library (src/android.rs). A process has one game, as cores cannot be
 * started twice in one: Rfe is the main screen, and RfeB, in a process of its own, a game.
 */
public abstract class RfeActivity extends SDLActivity {
    static final String ARGUMENTS = "rfe.arguments", ENVIRONMENT = "rfe.environment";

    /** There is another one in this process, which goes on. */
    protected boolean twice;

    /** On the second screen, such as the AYN Thor's lower one: what rfe draws there */
    private Presentation second;
    /** Is this in view? Only then is there something on the second screen. */
    private boolean seen;

    private final DisplayManager.DisplayListener displays = new DisplayManager.DisplayListener() {
        @Override public void onDisplayAdded(int id) { showSecond(); }
        @Override public void onDisplayRemoved(int id) { showSecond(); }
        @Override public void onDisplayChanged(int id) { showSecond(); }
    };

    /** The second screen's surface, null when it goes; rfe draws on it from its own thread. */
    private static native void secondSurface(Surface surface);

    /** A finger on the second screen, in its pixels; down is false when it is lifted. */
    private static native void secondTouch(boolean down, float x, float y);

    @Override
    protected void onCreate(Bundle saved) {
        fixed = getSharedPreferences(SCREEN, MODE_PRIVATE).getString(ORIENTATION, "");
        // rfe's folders, as XDG would have them on the desktop
        File files = getFilesDir();
        try {
            set("HOME", files.getPath());
            set("XDG_CONFIG_HOME", new File(files, "config").getPath());
            set("XDG_DATA_HOME", new File(files, "data").getPath());
            set("XDG_CACHE_HOME", new File(files, "cache").getPath());
            set("TMPDIR", getCacheDir().getPath());
            set("RFE_NATIVE_LIBRARIES", getApplicationInfo().nativeLibraryDir);
            String[] environment = getIntent().getStringArrayExtra(ENVIRONMENT);
            if (environment != null) {
                for (String e : environment) {
                    int at = e.indexOf('=');
                    if (at > 0)
                        set(e.substring(0, at), e.substring(at + 1));
                }
            }
        } catch (ErrnoException e) {
            Log.e("rfe", "cannot set the environment", e);
        }
        super.onCreate(saved);
        // Android's keyboard covers the lower part of the window, which stays as it is.
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING);
        // No green frame round the window when keys are used
        if (getContentView() != null)
            mSurface.setDefaultFocusHighlightEnabled(false);
        turn();
        getSystemService(DisplayManager.class).registerDisplayListener(displays, new Handler(Looper.getMainLooper()));
    }

    /**
     * A gamepad's own Back and Home keys: SDL would make Back the gamepad's Select, so that it could
     * not be told from Select, and knows nothing of Home. They go to rfe as keys instead: Android's
     * Back, and Menu for Home. Both open the pause menu in a game (android.rs). The AYN Thor's
     * "Return" sends Back, and so does a first press of its "Home": only a second press soon after
     * sends Home, which Android keeps for itself, for AYN's launcher.
     */
    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        int code = event.getKeyCode();
        InputDevice device = event.getDevice();
        boolean pad = device != null && (device.getSources() & (InputDevice.SOURCE_GAMEPAD | InputDevice.SOURCE_JOYSTICK)) != 0;
        if (pad && (code == KeyEvent.KEYCODE_BACK || code == KeyEvent.KEYCODE_HOME)) {
            int key = code == KeyEvent.KEYCODE_BACK ? KeyEvent.KEYCODE_BACK : KeyEvent.KEYCODE_MENU;
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                onNativeKeyDown(key);
            } else if (event.getAction() == KeyEvent.ACTION_UP) {
                onNativeKeyUp(key);
            }
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    /** Is there a real keyboard with letters? */
    public boolean hasKeyboard() {
        Configuration now = getResources().getConfiguration();
        return now.keyboard == Configuration.KEYBOARD_QWERTY && now.hardKeyboardHidden != Configuration.HARDKEYBOARDHIDDEN_YES;
    }

    /** Is there anything to put buttons on, and no keyboard with letters to play with instead? */
    public boolean wantsTouchpad() {
        return !hasKeyboard() && getPackageManager().hasSystemFeature(PackageManager.FEATURE_TOUCHSCREEN);
    }

    /** A game is shown that is larger on a wide screen. */
    private volatile boolean wide;

    private static final String SCREEN = "screen", ORIENTATION = "orientation";
    /** What the user has set: "landscape" or "portrait", else it depends. It is kept here, so that a new activity begins with it. */
    private volatile String fixed = "";

    /** From rfe, on any thread: sets it, if there is something to set, and returns it. */
    public String orientation(String[] to) {
        if (to.length > 0) {
            fixed = to[0];
            getSharedPreferences(SCREEN, MODE_PRIVATE).edit().putString(ORIENTATION, fixed).commit();
            runOnUiThread(this::turn);
        }
        return fixed;
    }

    /** From rfe, on SDL's thread: a game begins, whose picture is wider than it is high. */
    public void turnWide() {
        wide = true;
        turn();
    }

    /** SDL's own idea of it, whenever something about its window changes */
    @Override
    public void setOrientationBis(int w, int h, boolean resizable, String hint) {
        turn();
    }

    /**
     * The menus, and games that are higher than wide, are as the device is held, if its owner lets
     * the screen turn. A wide game is always on its side, and turns over with the device even if the
     * owner does not: that lock is about upright or not. A device with a second screen is no phone:
     * its own settings know how it is held. What the user has set in rfe goes before all this.
     */
    private void turn() {
        boolean two = secondScreen() != null;
        if (fixed.equals("portrait")) {
            setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT);
            return;
        }
        setRequestedOrientation(!wide && !fixed.equals("landscape") ? ActivityInfo.SCREEN_ORIENTATION_USER
            : two ? ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE : ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);
    }

    @Override
    protected void onStart() {
        super.onStart();
        seen = true;
        showSecond();
    }

    @Override
    protected void onStop() {
        seen = false;
        hideSecond();
        super.onStop();
    }

    /**
     * The device's own second screen, or null. A television that is plugged in is for presentations too, and
     * Android lists it before that; but it shows a copy of the main screen as long as nothing else is on it.
     */
    private Display secondScreen() {
        Display found = null;
        for (Display display : getSystemService(DisplayManager.class).getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION)) {
            DeviceProductInfo info = Build.VERSION.SDK_INT >= 31 ? display.getDeviceProductInfo() : null;
            int sink = info == null ? DeviceProductInfo.CONNECTION_TO_SINK_UNKNOWN : info.getConnectionToSinkType();
            // Those that are built in come last. The AYN Thor does not say of its own what they are.
            if (sink == DeviceProductInfo.CONNECTION_TO_SINK_UNKNOWN || sink == DeviceProductInfo.CONNECTION_TO_SINK_BUILT_IN)
                found = display;
        }
        return found;
    }

    /**
     * Shows a surface on the device's second screen, if there is one and this is in view.
     * It is a dialog, but must not act as one: with the focus, which a finger on it would give it, the
     * gamepad's buttons went there instead of to the game, and Back closed it (Android also makes a
     * Back of a B that nobody wants).
     */
    private void showSecond() {
        Display display = seen && !isFinishing() ? secondScreen() : null;
        if (second != null && (display == null || second.getDisplay().getDisplayId() != display.getDisplayId()))
            hideSecond();
        if (second != null || display == null)
            return;
        Presentation presentation = new Presentation(this, display);
        presentation.setCancelable(false);
        presentation.getWindow().addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);
        // Android itself closes it when the screen changes, e.g. its size. Then there is to be a new one.
        presentation.setOnDismissListener(d -> {
            if (second == presentation) {
                second = null;
                secondSurface(null);
                new Handler(Looper.getMainLooper()).post(this::showSecond);
            }
        });
        SurfaceView view = new SurfaceView(presentation.getContext());
        view.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override public void surfaceCreated(SurfaceHolder holder) {}
            @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) { if (second == presentation) secondSurface(holder.getSurface()); }
            @Override public void surfaceDestroyed(SurfaceHolder holder) { if (second == presentation) secondSurface(null); }
        });
        view.setOnTouchListener((v, e) -> {
            int action = e.getActionMasked();
            secondTouch(action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL, e.getX(), e.getY());
            return true;
        });
        presentation.setContentView(view);
        try {
            second = presentation;
            presentation.show();
        } catch (WindowManager.InvalidDisplayException e) {
            second = null;
            Log.w("rfe", "cannot show on the second screen", e);
        }
    }

    private void hideSecond() {
        if (second != null) {
            Presentation old = second;
            second = null;
            secondSurface(null);
            old.dismiss();
        }
    }

    private final Near near = new Near(this);

    /** From rfe, on any thread: see Near. */
    public String near(String[] what) {
        return near.ask(what);
    }

    private final Folders folders = new Folders(this);

    /** From rfe, on any thread: see Folders. */
    public String folders(String[] what) {
        return folders.ask(what);
    }

    private final Updater updater = new Updater(this);

    /** From rfe, on any thread: see Updater. */
    public String update(String[] what) {
        return updater.ask(what);
    }

    @Override
    protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (code == Folders.CHOOSE)
            folders.chosen(result, data);
        else if (code == Folders.ALLOW)
            folders.answered();
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        if (code == Near.PERMISSION)
            near.answered(results.length > 0 && results[0] == android.content.pm.PackageManager.PERMISSION_GRANTED);
        else if (code == Folders.ALLOW)
            folders.answered();
    }

    private static void set(String name, String value) throws ErrnoException {
        Os.setenv(name, value, true);
    }

    @Override
    protected String[] getLibraries() {
        return new String[] {"rfe"};
    }

    @Override
    protected String[] getArguments() {
        String[] arguments = getIntent().getStringArrayExtra(ARGUMENTS);
        return arguments != null ? arguments : new String[] {"--big-picture"};
    }

    /** From rfe, on SDL's thread: a game, in the other process, in front of this one */
    public void play(String[] arguments, String[] environment) {
        startActivity(new Intent(this, RfeB.class).putExtra(ARGUMENTS, arguments).putExtra(ENVIRONMENT, environment)
            .addFlags(Intent.FLAG_ACTIVITY_NO_ANIMATION));
    }

    @Override
    protected void onDestroy() {
        getSystemService(DisplayManager.class).unregisterDisplayListener(displays);
        updater.close();
        hideSecond();
        super.onDestroy();
        // No process outlives its activity: a core may have been loaded in it. Not System.exit, whose
        // destructors would pull the rug from under Android's threads that still draw.
        if (isFinishing() && !twice)
            android.os.Process.killProcess(android.os.Process.myPid());
    }
}
