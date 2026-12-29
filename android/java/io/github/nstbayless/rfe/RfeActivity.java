package io.github.nstbayless.rfe;

import android.app.Presentation;
import android.content.Intent;
import android.hardware.display.DisplayManager;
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

    private final DisplayManager.DisplayListener displays = new DisplayManager.DisplayListener() {
        @Override public void onDisplayAdded(int id) { showSecond(); }
        @Override public void onDisplayRemoved(int id) { showSecond(); }
        @Override public void onDisplayChanged(int id) {}
    };

    /** The second screen's surface, null when it goes; rfe draws on it from its own thread. */
    private static native void secondSurface(Surface surface);

    /** A finger on the second screen, in its pixels; down is false when it is lifted. */
    private static native void secondTouch(boolean down, float x, float y);

    @Override
    protected void onCreate(Bundle saved) {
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

    @Override
    protected void onStart() {
        super.onStart();
        showSecond();
    }

    @Override
    protected void onStop() {
        hideSecond();
        super.onStop();
    }

    /** Shows a surface on the first screen for presentations, if there is one and this is in view. */
    private void showSecond() {
        Display[] all = getSystemService(DisplayManager.class).getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION);
        Display display = all.length > 0 && !isFinishing() ? all[0] : null;
        if (second != null && (display == null || second.getDisplay().getDisplayId() != display.getDisplayId()))
            hideSecond();
        if (second != null || display == null)
            return;
        Presentation presentation = new Presentation(this, display);
        SurfaceView view = new SurfaceView(presentation.getContext());
        view.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override public void surfaceCreated(SurfaceHolder holder) {}
            @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) { secondSurface(holder.getSurface()); }
            @Override public void surfaceDestroyed(SurfaceHolder holder) { secondSurface(null); }
        });
        view.setOnTouchListener((v, e) -> {
            int action = e.getActionMasked();
            secondTouch(action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL, e.getX(), e.getY());
            return true;
        });
        presentation.setContentView(view);
        try {
            presentation.show();
            second = presentation;
        } catch (WindowManager.InvalidDisplayException e) {
            Log.w("rfe", "cannot show on the second screen", e);
        }
    }

    private void hideSecond() {
        if (second != null) {
            second.dismiss();
            second = null;
            secondSurface(null);
        }
    }

    private final Near near = new Near(this);

    /** From rfe, on any thread: see Near. */
    public String near(String[] what) {
        return near.ask(what);
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        if (code == Near.PERMISSION)
            near.answered(results.length > 0 && results[0] == android.content.pm.PackageManager.PERMISSION_GRANTED);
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
        hideSecond();
        super.onDestroy();
        // No process outlives its activity: a core may have been loaded in it. Not System.exit, whose
        // destructors would pull the rug from under Android's threads that still draw.
        if (isFinishing() && !twice)
            android.os.Process.killProcess(android.os.Process.myPid());
    }
}
