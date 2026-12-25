package dev.icreate;

import android.graphics.RectF;
import android.os.Build;
import android.text.InputType;
import android.view.Display;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.PointerIcon;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import java.util.HashMap;

/** Everything one sees. The engine draws all of it, so this only passes input on. */
final class CanvasView extends SurfaceView implements SurfaceHolder.Callback {
    private static int views;

    private final int id = ++views;
    private final long engine;
    /** What each pointer was when it came down: a button on the pen must not change a stroke. */
    private final HashMap<Long, int[]> held = new HashMap<>();
    private RectF textField;
    private int keyboardHeight;
    /** Whether the field has room for several lines. */
    private boolean severalLines;
    /** What the keyboard has written of a word that it may still change. */
    private String announced = "";

    CanvasView(MainActivity context, long engine) {
        super(context);
        this.engine = engine;
        getHolder().addCallback(this);
        setFocusable(true);
        setFocusableInTouchMode(true);
        setDefaultFocusHighlightEnabled(false);
    }

    // The surface

    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        ((MainActivity) getContext()).prefer(fastestMode());
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        float fastest = fastestRefresh();
        if (Build.VERSION.SDK_INT >= 30) {
            holder.getSurface().setFrameRate(fastest, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
        }
        NativeEngine.nativeSurfaceCreated(engine, id, holder.getSurface(),
                getWidth(), getHeight(), density(), fastest);
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        NativeEngine.nativeSurfaceChanged(engine, id, width, height, density(), fastestRefresh());
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        NativeEngine.nativeSurfaceDestroyed(engine, id);
    }

    /** Lets Android replace the surface, as nothing can be drawn to this one any more. */
    void renewSurface() {
        // Hiding the view takes it away.
        setVisibility(INVISIBLE);
        post(() -> {
            setVisibility(VISIBLE);
            requestFocus();
        });
    }

    private float density() {
        return getResources().getDisplayMetrics().density;
    }

    /** At the resolution the screen has now. */
    private Display.Mode fastestMode() {
        Display display = getDisplay();
        Display.Mode best = display.getMode();
        for (Display.Mode mode : display.getSupportedModes()) {
            if (mode.getPhysicalWidth() == best.getPhysicalWidth()
                    && mode.getPhysicalHeight() == best.getPhysicalHeight()
                    && mode.getRefreshRate() > best.getRefreshRate()) {
                best = mode;
            }
        }
        return best;
    }

    private float fastestRefresh() {
        return getDisplay() == null ? 60 : fastestMode().getRefreshRate();
    }

    // Pens, fingers and mice

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        int index = event.getActionIndex();
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                // Every sample as it comes in, not once per frame.
                requestUnbufferedDispatch(event);
                requestFocus();
                press(event, index);
                break;
            case MotionEvent.ACTION_POINTER_DOWN:
                press(event, index);
                break;
            case MotionEvent.ACTION_MOVE:
                for (int past = 0; past < event.getHistorySize(); past++) {
                    for (int i = 0; i < event.getPointerCount(); i++) {
                        send(event, i, past, NativeEngine.MOVE);
                    }
                }
                for (int i = 0; i < event.getPointerCount(); i++) {
                    send(event, i, -1, NativeEngine.MOVE);
                }
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                // The system noticed that it was a palm.
                boolean palm = Build.VERSION.SDK_INT >= 33
                        && (event.getFlags() & MotionEvent.FLAG_CANCELED) != 0;
                send(event, index, -1, palm ? NativeEngine.CANCEL : NativeEngine.UP);
                held.remove(key(event, index));
                if (textField != null) {
                    // Something else may be written now, or somewhere else.
                    leaveWord();
                    // It may have been put away while the field stayed active.
                    showKeyboard();
                }
                break;
            case MotionEvent.ACTION_CANCEL:
                for (int i = 0; i < event.getPointerCount(); i++) {
                    send(event, i, -1, NativeEngine.CANCEL);
                    held.remove(key(event, i));
                }
                break;
        }
        return true;
    }

    @Override
    public boolean onHoverEvent(MotionEvent event) {
        if (event.getActionMasked() == MotionEvent.ACTION_HOVER_EXIT) {
            NativeEngine.nativePointerLeft(engine);
        } else {
            boolean pen = tool(event, 0) != NativeEngine.MOUSE;
            send(event, 0, -1, pen ? NativeEngine.HOVER : NativeEngine.MOVE);
        }
        return true;
    }

    @Override
    public boolean onGenericMotionEvent(MotionEvent event) {
        if (event.getActionMasked() == MotionEvent.ACTION_SCROLL) {
            NativeEngine.nativeWheel(engine, event.getX(), event.getY(),
                    event.getAxisValue(MotionEvent.AXIS_VSCROLL));
            return true;
        }
        return super.onGenericMotionEvent(event);
    }

    @Override
    public PointerIcon onResolvePointerIcon(MotionEvent event, int index) {
        return PointerIcon.getSystemIcon(getContext(), PointerIcon.TYPE_CROSSHAIR);
    }

    /** Pens and fingers come from different devices, which count their pointers separately. */
    private static long key(MotionEvent event, int index) {
        return ((long) event.getDeviceId() << 8) | event.getPointerId(index);
    }

    private static int tool(MotionEvent event, int index) {
        switch (event.getToolType(index)) {
            case MotionEvent.TOOL_TYPE_STYLUS:
                boolean pressed = (event.getButtonState() & MotionEvent.BUTTON_STYLUS_PRIMARY) != 0;
                return pressed ? NativeEngine.ERASER : NativeEngine.PEN;
            case MotionEvent.TOOL_TYPE_ERASER:
                return NativeEngine.ERASER;
            case MotionEvent.TOOL_TYPE_MOUSE:
                return NativeEngine.MOUSE;
            default:
                return NativeEngine.FINGER;
        }
    }

    private void press(MotionEvent event, int index) {
        int tool = tool(event, index);
        int button = 0;
        if (tool == NativeEngine.MOUSE) {
            int buttons = event.getButtonState();
            button = (buttons & MotionEvent.BUTTON_SECONDARY) != 0 ? 1
                    : (buttons & MotionEvent.BUTTON_TERTIARY) != 0 ? 2 : 0;
        }
        held.put(key(event, index), new int[] {tool, button});
        send(event, index, -1, NativeEngine.DOWN);
    }

    /** `past` is an index into the history, or -1 for the newest sample. */
    private void send(MotionEvent e, int i, int past, int phase) {
        long key = key(e, i);
        int[] was = held.get(key);
        int tool = was != null ? was[0] : tool(e, i);
        int button = was != null ? was[1] : 0;
        int tilt = MotionEvent.AXIS_TILT;
        int turn = MotionEvent.AXIS_ORIENTATION;
        if (past >= 0) {
            NativeEngine.nativePointer(engine, key, tool, phase, button,
                    e.getHistoricalX(i, past), e.getHistoricalY(i, past),
                    e.getHistoricalPressure(i, past),
                    e.getHistoricalAxisValue(tilt, i, past),
                    e.getHistoricalAxisValue(turn, i, past),
                    e.getHistoricalEventTime(past) * 1_000_000L);
        } else {
            NativeEngine.nativePointer(engine, key, tool, phase, button,
                    e.getX(i), e.getY(i), e.getPressure(i),
                    e.getAxisValue(tilt, i), e.getAxisValue(turn, i),
                    e.getEventTime() * 1_000_000L);
        }
    }

    // Typing

    /** `field` is where the text is, or null if nothing can be typed any more. */
    void setTextField(RectF field) {
        boolean had = textField != null;
        textField = field;
        if (field != null && !had) {
            showKeyboard();
        } else if (field == null && had) {
            keyboard().hideSoftInputFromWindow(getWindowToken(), 0);
            keyboard().restartInput(this);
        }
        stayVisible();
    }

    void setSeveralLines(boolean several) {
        if (severalLines != several) {
            severalLines = several;
            announced = "";
            keyboard().restartInput(this);
        }
    }

    /** From now on the keyboard must not change what it wrote before. */
    private void leaveWord() {
        if (!announced.isEmpty()) {
            announced = "";
            keyboard().restartInput(this);
        }
    }

    /** How much of the window it covers. */
    void setKeyboardHeight(int height) {
        keyboardHeight = height;
        stayVisible();
    }

    /** Moves everything up as far as needed to see what is being typed. */
    private void stayVisible() {
        float shift = 0;
        if (textField != null && keyboardHeight > 0) {
            float room = getHeight() - keyboardHeight - 24 * density();
            shift = Math.min(Math.max(textField.bottom - room, 0), Math.max(textField.top, 0));
        }
        setTranslationY(-shift);
    }

    private InputMethodManager keyboard() {
        return getContext().getSystemService(InputMethodManager.class);
    }

    private void showKeyboard() {
        requestFocus();
        keyboard().restartInput(this);
        keyboard().showSoftInput(this, 0);
    }

    @Override
    public boolean onCheckIsTextEditor() {
        // Otherwise the shortcuts of a real keyboard would bring up the one on the screen.
        return textField != null;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo info) {
        announced = "";
        if (textField == null) {
            return null;
        }
        info.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        info.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN | EditorInfo.IME_FLAG_NO_EXTRACT_UI;
        if (severalLines) {
            // With a key for new lines, emoji, and every language the keyboard knows.
            info.inputType |= InputType.TYPE_TEXT_FLAG_MULTI_LINE;
            info.imeOptions |= EditorInfo.IME_ACTION_NONE | EditorInfo.IME_FLAG_NO_ENTER_ACTION;
        } else {
            // Keyboards write finished letters into these.
            info.inputType |= InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD;
            info.imeOptions |= EditorInfo.IME_ACTION_DONE;
        }
        return new BaseInputConnection(this, false) {
            /** Some keyboards only announce a word before they finish it. */
            private void replace(CharSequence text) {
                String now = text.toString();
                int same = 0;
                while (same < Math.min(now.length(), announced.length())
                        && now.charAt(same) == announced.charAt(same)) {
                    same++;
                }
                // Never half of an emoji.
                if (same > 0 && Character.isHighSurrogate(now.charAt(same - 1))) {
                    same--;
                }
                erase(announced.codePointCount(same, announced.length()));
                now.substring(same).codePoints().forEach(c -> type(c));
                announced = now;
            }

            @Override
            public boolean setComposingText(CharSequence text, int cursor) {
                replace(text);
                return true;
            }

            @Override
            public boolean commitText(CharSequence text, int cursor) {
                replace(text);
                announced = "";
                return true;
            }

            @Override
            public boolean finishComposingText() {
                announced = "";
                return true;
            }

            @Override
            public boolean deleteSurroundingText(int before, int after) {
                erase(before);
                for (int i = 0; i < after; i++) {
                    key(2, false);
                }
                announced = "";
                return true;
            }

            @Override
            public boolean deleteSurroundingTextInCodePoints(int before, int after) {
                return deleteSurroundingText(before, after);
            }

            @Override
            public boolean performEditorAction(int action) {
                key(7, false);
                return true;
            }
        };
    }

    private void type(int character) {
        if (character == '\n') {
            key(7, false);
        } else {
            NativeEngine.nativeKey(engine, character, 0, 0, false);
        }
    }

    private void erase(int count) {
        for (int i = 0; i < count; i++) {
            key(1, false);
        }
    }

    private void key(int key, boolean shift) {
        NativeEngine.nativeKey(engine, 0, key, 0, shift);
    }

    @Override
    public boolean onKeyDown(int code, KeyEvent event) {
        boolean shift = event.isShiftPressed();
        int key = editKey(code);
        int action = event.isCtrlPressed() ? shortcut(code, shift) : plainShortcut(code);
        int character = event.isCtrlPressed() ? 0 : event.getUnicodeChar();
        if (event.isSystem() || (key == 0 && action == 0 && character == 0)) {
            return super.onKeyDown(code, event);
        }
        leaveWord();
        // The engine uses the letter while something is being typed, and else the action.
        NativeEngine.nativeKey(engine, key == 0 ? character : 0, key, action, shift);
        return true;
    }

    private static int editKey(int code) {
        switch (code) {
            case KeyEvent.KEYCODE_DEL: return 1;
            case KeyEvent.KEYCODE_FORWARD_DEL: return 2;
            case KeyEvent.KEYCODE_DPAD_LEFT: return 3;
            case KeyEvent.KEYCODE_DPAD_RIGHT: return 4;
            case KeyEvent.KEYCODE_MOVE_HOME: return 5;
            case KeyEvent.KEYCODE_MOVE_END: return 6;
            case KeyEvent.KEYCODE_ENTER:
            case KeyEvent.KEYCODE_NUMPAD_ENTER: return 7;
            case KeyEvent.KEYCODE_TAB: return 8;
            case KeyEvent.KEYCODE_DPAD_UP: return 9;
            case KeyEvent.KEYCODE_DPAD_DOWN: return 10;
            default: return 0;
        }
    }

    private static int shortcut(int code, boolean shift) {
        switch (code) {
            case KeyEvent.KEYCODE_Z: return shift ? 2 : 1;
            case KeyEvent.KEYCODE_Y: return 2;
            case KeyEvent.KEYCODE_S: return 3;
            case KeyEvent.KEYCODE_C: return shift ? 11 : 8;
            case KeyEvent.KEYCODE_X: return 9;
            case KeyEvent.KEYCODE_V: return 10;
            default: return 0;
        }
    }

    private static int plainShortcut(int code) {
        switch (code) {
            case KeyEvent.KEYCODE_E: return 4;
            case KeyEvent.KEYCODE_B: return 5;
            case KeyEvent.KEYCODE_LEFT_BRACKET: return 6;
            case KeyEvent.KEYCODE_RIGHT_BRACKET: return 7;
            default: return 0;
        }
    }
}
