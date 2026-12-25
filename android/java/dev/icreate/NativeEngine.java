package dev.icreate;

import android.app.ActivityManager;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.view.Surface;

/** The engine, written in Rust. There is one for as long as the process lives. */
final class NativeEngine {
    // What the engine asks for.
    static final int OPEN = 0, IMPORT = 1, IMPORT_CODES = 2, CHOOSE_TIP = 3;
    static final int HAND_OVER = 4, SHOW_FILE = 5, QUIT = 6, ADD_PICTURE = 7;
    static final int COPY = 8, PASTE = 9, SHARE = 10, REFERENCE = 11;
    static final int FONTS = 13, KEYBOARD_LINES = 14, RENEW_SURFACE = 15;
    // What it is told. Those above up to CHOOSE_TIP, and ADD_PICTURE, COPY, PASTE, REFERENCE
    // and FONTS, as well.
    static final int BACK = 4, CANCELLED = 5, SHARED = 12;

    static final int PEN = 0, ERASER = 1, MOUSE = 2, FINGER = 3;
    static final int HOVER = 0, DOWN = 1, MOVE = 2, UP = 3, CANCEL = 4;

    /** Called on the UI thread. */
    interface Listener {
        void onRequest(int kind, String text);

        void onKeyboard(boolean show, float left, float top, float right, float bottom);

        void onError(String message);
    }

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static long handle;
    private static Listener listener;
    /** Something went wrong while nobody was there to be told. */
    private static String error;

    private NativeEngine() {}

    static long start(Context context) {
        if (handle == 0) {
            Files.tidy(context);
            System.loadLibrary("platform_android");
            ActivityManager.MemoryInfo memory = new ActivityManager.MemoryInfo();
            context.getSystemService(ActivityManager.class).getMemoryInfo(memory);
            handle = nativeCreate(
                    context.getFilesDir().getPath(), context.getCacheDir().getPath(), memory.totalMem);
        }
        return handle;
    }

    static void listen(Listener now) {
        listener = now;
        if (now != null && error != null) {
            now.onError(error);
            error = null;
        }
    }

    static void forget(Listener old) {
        if (listener == old) {
            listener = null;
        }
    }

    // Called from Rust, on any thread.

    static void onRequest(int kind, String text) {
        MAIN.post(() -> {
            if (listener != null) {
                listener.onRequest(kind, text);
            }
        });
    }

    static void onKeyboard(boolean show, float left, float top, float right, float bottom) {
        MAIN.post(() -> {
            if (listener != null) {
                listener.onKeyboard(show, left, top, right, bottom);
            }
        });
    }

    static void onError(String message) {
        MAIN.post(() -> {
            if (listener != null) {
                listener.onError(message);
            } else {
                error = message;
            }
        });
    }

    static native long nativeCreate(String files, String cache, long memory);

    static native void nativeSurfaceCreated(long handle, int view, Surface surface,
            int width, int height, float density, float refreshHz);

    static native void nativeSurfaceChanged(long handle, int view,
            int width, int height, float density, float refreshHz);

    static native void nativeSurfaceDestroyed(long handle, int view);

    static native void nativePause(long handle);

    static native void nativePointer(long handle, long id, int tool, int phase, int button,
            float x, float y, float pressure, float tilt, float orientation, long nanos);

    static native void nativePointerLeft(long handle);

    static native void nativeWheel(long handle, float x, float y, float steps);

    static native void nativeKey(long handle, int character, int key, int action, boolean shift);

    static native void nativeFile(long handle, int command, String[] paths);
}
