package dev.icreate;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Intent;
import android.graphics.Insets;
import android.graphics.RectF;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.Display;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.MimeTypeMap;
import android.widget.FrameLayout;
import android.widget.Toast;
import android.window.OnBackInvokedDispatcher;
import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** The only window. The engine draws everything in it and asks for what only Android can do. */
public final class MainActivity extends Activity implements NativeEngine.Listener {
    /** What the user is choosing a place for. Comes after the engine's own requests. */
    private static final int DELIVER = 100;
    /** Those that need a picture which the engine can read. */
    private static final List<Integer> PICTURES = Arrays.asList(NativeEngine.ADD_PICTURE,
            NativeEngine.PASTE, NativeEngine.REFERENCE, NativeEngine.SHARED);
    private static final ExecutorService COPIES = Executors.newSingleThreadExecutor();
    /** Outlives the activity, like the dialog it belongs to. */
    private static File outgoing;

    private long engine;
    private CanvasView canvas;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        engine = NativeEngine.start(this);
        if (engine == 0) {
            onError("The engine could not start");
            return;
        }
        canvas = new CanvasView(this, engine);
        FrameLayout root = new FrameLayout(this);
        root.addView(canvas);
        setContentView(root);
        NativeEngine.listen(this);
        useWholeScreen(root);
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::goBack);
        }
        if (state == null) {
            receive(getIntent());
        }
    }

    /** Many devices only refresh as often as they can if they are asked to. */
    void prefer(Display.Mode mode) {
        WindowManager.LayoutParams params = getWindow().getAttributes();
        params.preferredDisplayModeId = mode.getModeId();
        getWindow().setAttributes(params);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        receive(intent);
    }

    @Override
    protected void onStop() {
        super.onStop();
        if (engine != 0) {
            NativeEngine.nativePause(engine);
        }
    }

    @Override
    protected void onDestroy() {
        NativeEngine.forget(this);
        super.onDestroy();
    }

    // The window

    @SuppressWarnings("deprecation")
    private void useWholeScreen(View root) {
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((view, insets) -> {
                Insets keyboard = insets.getInsets(WindowInsets.Type.ime());
                canvas.setKeyboardHeight(keyboard.bottom);
                return WindowInsets.CONSUMED;
            });
        }
        hideBars();
    }

    @SuppressWarnings("deprecation")
    private void hideBars() {
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController bars = getWindow().getInsetsController();
            if (bars != null) {
                bars.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                bars.hide(WindowInsets.Type.systemBars());
            }
        } else {
            getWindow().getDecorView().setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY | View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
        }
    }

    @Override
    public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused) {
            hideBars();
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        goBack();
    }

    private void goBack() {
        tell(NativeEngine.BACK);
    }

    private void tell(int command, String... paths) {
        if (engine != 0) {
            NativeEngine.nativeFile(engine, command, paths);
        }
    }

    // What the engine asks for

    @Override
    public void onRequest(int kind, String text) {
        switch (kind) {
            case NativeEngine.OPEN:
                choose(kind, "*/*", false);
                break;
            case NativeEngine.IMPORT:
            // Few file managers know what kind of file a font is.
            case NativeEngine.FONTS:
                choose(kind, "*/*", true);
                break;
            case NativeEngine.IMPORT_CODES:
                choose(kind, "image/*", true);
                break;
            case NativeEngine.CHOOSE_TIP:
                choose(kind, "image/png", false);
                break;
            case NativeEngine.ADD_PICTURE:
            case NativeEngine.REFERENCE:
                choose(kind, "image/*", false);
                break;
            case NativeEngine.KEYBOARD_LINES:
                canvas.setSeveralLines(!text.isEmpty());
                break;
            case NativeEngine.RENEW_SURFACE:
                canvas.renewSurface();
                break;
            case NativeEngine.COPY:
                copy(new File(text));
                break;
            case NativeEngine.PASTE:
                paste();
                break;
            case NativeEngine.SHARE:
                share(new File(text));
                break;
            case NativeEngine.HAND_OVER:
            case NativeEngine.SHOW_FILE:
                handOver(new File(text));
                break;
            case NativeEngine.QUIT:
                moveTaskToBack(true);
                break;
        }
    }

    @Override
    public void onKeyboard(boolean show, float left, float top, float right, float bottom) {
        canvas.setTextField(show ? new RectF(left, top, right, bottom) : null);
    }

    @Override
    public void onError(String message) {
        Log.e("iCreate", message);
        if (isFinishing()) {
            return;
        }
        new AlertDialog.Builder(this)
                .setTitle("iCreate has to restart")
                .setMessage("Something went wrong. Everything up to the last automatic save is "
                        + "in the gallery.\n\n" + message)
                .setCancelable(false)
                .setPositiveButton("Close", (dialog, button) -> end())
                .setNeutralButton("Copy the message", (dialog, button) -> {
                    getSystemService(ClipboardManager.class)
                            .setPrimaryClip(ClipData.newPlainText("iCreate", message));
                    end();
                })
                .show();
    }

    /** The engine cannot be started twice in one process. */
    private void end() {
        finishAndRemoveTask();
        android.os.Process.killProcess(android.os.Process.myPid());
    }

    @SuppressWarnings("deprecation")
    private void ask(Intent intent, int code) {
        try {
            startActivityForResult(intent, code);
        } catch (ActivityNotFoundException e) {
            say("This device has no app for choosing files");
            tell(NativeEngine.CANCELLED);
        }
    }

    private void choose(int code, String type, boolean several) {
        ask(new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType(type)
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, several), code);
    }

    private void copy(File file) {
        try {
            Uri uri = PictureProvider.keep(this, file, PictureProvider.CLIPBOARD);
            // Whoever pastes it may read this one file.
            getSystemService(ClipboardManager.class)
                    .setPrimaryClip(ClipData.newUri(getContentResolver(), "Picture", uri));
            tell(NativeEngine.COPY);
        } catch (IOException | RuntimeException e) {
            Log.e("iCreate", "could not copy", e);
            say("Could not copy: " + e.getMessage());
        }
    }

    /** Only when asked to, as Android tells the user that the clipboard was read. */
    private void paste() {
        Uri picture = null;
        try {
            ClipData clip = getSystemService(ClipboardManager.class).getPrimaryClip();
            for (int i = 0; clip != null && picture == null && i < clip.getItemCount(); i++) {
                Uri uri = clip.getItemAt(i).getUri();
                if (uri != null && "content".equals(uri.getScheme()) && isPicture(clip, uri)) {
                    picture = uri;
                }
            }
        } catch (RuntimeException e) {
            Log.e("iCreate", "could not read the clipboard", e);
        }
        if (picture == null) {
            tell(NativeEngine.PASTE);
        } else {
            fetch(Collections.singletonList(picture), NativeEngine.PASTE);
        }
    }

    private boolean isPicture(ClipData clip, Uri uri) {
        String type = getContentResolver().getType(uri);
        return type == null
                ? clip.getDescription().hasMimeType("image/*")
                : type.startsWith("image/");
    }

    private void share(File file) {
        try {
            Uri uri = PictureProvider.keep(this, file, PictureProvider.SHARED);
            Intent send = new Intent(Intent.ACTION_SEND)
                    .setType("image/png")
                    .putExtra(Intent.EXTRA_STREAM, uri)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            // The apps to choose from may look at it as well.
            send.setClipData(ClipData.newUri(getContentResolver(), "Picture", uri));
            Intent choose = Intent.createChooser(send, null);
            choose.putExtra(Intent.EXTRA_EXCLUDE_COMPONENTS,
                    new ComponentName[] {getComponentName()});
            startActivity(choose);
        } catch (IOException | RuntimeException e) {
            Log.e("iCreate", "could not share", e);
            say("Could not share the picture: " + e.getMessage());
        }
    }

    private void handOver(File file) {
        outgoing = file;
        String name = file.getName();
        String type = name.endsWith(".png") ? "image/png"
                : name.endsWith(".mp4") ? "video/mp4"
                : name.endsWith(".psd") ? photoshop() : "application/octet-stream";
        ask(new Intent(Intent.ACTION_CREATE_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType(type)
                .putExtra(Intent.EXTRA_TITLE, name), DELIVER);
    }

    /** As this version of Android calls it. Otherwise it would add another ending to the name. */
    private static String photoshop() {
        String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension("psd");
        return type == null ? "application/octet-stream" : type;
    }

    @Override
    @SuppressWarnings("deprecation")
    protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        List<Uri> chosen = result == RESULT_OK ? uris(data) : new ArrayList<>();
        if (chosen.isEmpty()) {
            tell(NativeEngine.CANCELLED);
        } else if (code == DELIVER) {
            deliver(chosen.get(0));
        } else {
            fetch(chosen, code);
        }
    }

    private void deliver(Uri to) {
        File file = outgoing;
        if (file == null) {
            say("Please try that again");
            return;
        }
        COPIES.execute(() -> {
            String done = "Saved " + file.getName();
            try {
                Files.deliver(getApplicationContext(), file, to);
            } catch (IOException | RuntimeException e) {
                Log.e("iCreate", "could not deliver a file", e);
                done = "Could not save " + file.getName() + ": " + e.getMessage();
            }
            String text = done;
            runOnUiThread(() -> say(text));
        });
    }

    /** From another app that shares something with this one. */
    @SuppressWarnings("deprecation")
    private void receive(Intent intent) {
        // Coming back to it from the list of recent apps does not send anything again.
        if (engine == 0 || intent == null
                || (intent.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) {
            return;
        }
        List<Uri> shared = new ArrayList<>();
        int how = NativeEngine.IMPORT;
        if (Intent.ACTION_SEND.equals(intent.getAction())) {
            Uri uri = intent.getParcelableExtra(Intent.EXTRA_STREAM);
            if (uri != null) {
                shared.add(uri);
                String type = intent.getType();
                if (type != null && type.startsWith("image/")) {
                    how = NativeEngine.SHARED;
                }
            }
        } else if (Intent.ACTION_SEND_MULTIPLE.equals(intent.getAction())) {
            List<Uri> uris = intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            if (uris != null) {
                shared.addAll(uris);
            }
        }
        // Another app must not make this one read its own files.
        shared.removeIf(uri -> uri == null || !"content".equals(uri.getScheme()));
        if (!shared.isEmpty()) {
            fetch(shared, how);
        }
    }

    private void fetch(List<Uri> from, int command) {
        COPIES.execute(() -> {
            List<String> paths = new ArrayList<>();
            String artwork = null;
            String problem = null;
            for (Uri uri : from) {
                try {
                    File file = PICTURES.contains(command)
                            ? Files.fetchPicture(getApplicationContext(), uri)
                            : Files.fetch(getApplicationContext(), uri);
                    String path = file.getPath();
                    if (path.endsWith(Files.ARTWORK)) {
                        artwork = path;
                    } else {
                        paths.add(path);
                    }
                } catch (IOException | RuntimeException e) {
                    Log.e("iCreate", "could not fetch a file", e);
                    problem = "Could not read the file: " + e.getMessage();
                }
            }
            String open = artwork;
            String text = problem;
            runOnUiThread(() -> {
                if (text != null) {
                    say(text);
                }
                if (open != null) {
                    tell(NativeEngine.OPEN, open);
                }
                if (!paths.isEmpty()) {
                    // Anything that is no artwork can only be imported.
                    int how = command == NativeEngine.OPEN ? NativeEngine.IMPORT : command;
                    tell(how, paths.toArray(new String[0]));
                } else if (open == null) {
                    tell(NativeEngine.CANCELLED);
                }
            });
        });
    }

    private static List<Uri> uris(Intent data) {
        List<Uri> uris = new ArrayList<>();
        if (data == null) {
            return uris;
        }
        ClipData several = data.getClipData();
        if (several != null) {
            for (int i = 0; i < several.getItemCount(); i++) {
                uris.add(several.getItemAt(i).getUri());
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        return uris;
    }

    private void say(String text) {
        Toast.makeText(this, text, Toast.LENGTH_LONG).show();
    }
}
