//! The native half of the Android app. `android/java/dev/icreate/NativeEngine.java` declares
//! what is here, and calls all of it from the UI thread.

#![cfg(target_os = "android")]

mod video;

use app_shell::{
    Action, Copying, EditKey, EngineConfig, EngineHandle, FileCommand, InputEvent, KeyPress,
    NOTHING_TO_PASTE, Pasted, ShellRequest, SurfaceInfo,
};
use core_engine::{InputSample, Phase, PointerButton, Tool};
use glam::Vec2;
use gpu_renderer::{PresentPreference, TileBudget, wgpu};
use jni::objects::{GlobalRef, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::{JNIEnv, JavaVM};
use ndk::native_window::NativeWindow;
use raw_window_handle::{AndroidDisplayHandle, HasWindowHandle, RawDisplayHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct Host {
    engine: EngineHandle,
    instance: wgpu::Instance,
    /// Held until the engine has let go of the surface created from it.
    window: Option<NativeWindow>,
    /// Which view the window is from. A new one can appear before the old one is gone.
    view: jint,
}

/// Calls the static methods of `NativeEngine`, from any thread.
struct Java {
    vm: JavaVM,
    class: GlobalRef,
}

impl Java {
    fn call(&self, method: &str, signature: &str, text: Option<&str>, numbers: &[JValue<'_, '_>]) {
        let result = self.vm.attach_current_thread().and_then(|mut env| {
            // Frees the string right away, as this thread never returns to Java.
            env.with_local_frame(4, |env| {
                let text = text.map(|text| env.new_string(text)).transpose()?;
                let mut values = numbers.to_vec();
                if let Some(text) = &text {
                    values.push(JValue::Object(text));
                }
                let class = <&JClass<'_>>::from(self.class.as_obj());
                let called = env.call_static_method(class, method, signature, &values);
                if env.exception_check()? {
                    env.exception_describe()?;
                    env.exception_clear()?;
                }
                called.map(drop)
            })
        });
        if let Err(e) = result {
            log::error!("could not call {method}: {e}");
        }
    }

    /// The numbers are the constants in `NativeEngine`.
    fn request(&self, request: ShellRequest) {
        let ask = |kind: jint, text: &str| {
            let signature = "(ILjava/lang/String;)V";
            self.call("onRequest", signature, Some(text), &[JValue::Int(kind)]);
        };
        let path = |path: &Path| path.to_string_lossy().into_owned();
        match request {
            ShellRequest::ChooseFileToOpen => ask(0, ""),
            ShellRequest::ChooseFilesToImport => ask(1, ""),
            ShellRequest::ChoosePicturesWithCodes => ask(2, ""),
            ShellRequest::ChooseTip => ask(3, ""),
            ShellRequest::HandOver(file) => ask(4, &path(&file)),
            ShellRequest::ShowFile(file) => ask(5, &path(&file)),
            ShellRequest::Quit => ask(6, ""),
            ShellRequest::ChoosePicture => ask(7, ""),
            ShellRequest::CopyFile(file) => ask(8, &path(&file)),
            ShellRequest::Paste => ask(9, ""),
            ShellRequest::Share(file) => ask(10, &path(&file)),
            ShellRequest::ChooseReference => ask(11, ""),
            ShellRequest::ChooseFonts => ask(13, ""),
            ShellRequest::KeyboardLines(lines) => ask(14, if lines { "several" } else { "" }),
            ShellRequest::RenewSurface => ask(15, ""),
            ShellRequest::Keyboard(field) => {
                let [left, top, right, bottom] = field.unwrap_or_default();
                let mut values = vec![JValue::Bool(field.is_some() as jboolean)];
                values.extend([left, top, right, bottom].map(JValue::Float));
                self.call("onKeyboard", "(ZFFFF)V", None, &values);
            }
            // The outbox is used for these.
            ShellRequest::ChooseFileToSave(_)
            | ShellRequest::ChooseFileToExport(_)
            | ShellRequest::ChooseFileToExportPhotoshop(_)
            | ShellRequest::ChooseFileToSaveVideo(_)
            | ShellRequest::ChooseFileToExportBrush(_)
            | ShellRequest::Copy(_) => {
                log::error!("not expected: {request:?}");
            }
        }
    }

    fn failed(&self, message: &str) {
        self.call("onError", "(Ljava/lang/String;)V", Some(message), &[]);
    }
}

fn text(env: &mut JNIEnv<'_>, text: &JString<'_>) -> String {
    env.get_string(text).map(Into::into).unwrap_or_default()
}

/// Never destroyed: the engine lives as long as the process, whatever happens to the activity.
/// Returns 0 if it cannot start.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_icreate_NativeEngine_nativeCreate<'a>(
    mut env: JNIEnv<'a>,
    class: JClass<'a>,
    files: JString<'a>,
    cache: JString<'a>,
    memory: jlong,
) -> jlong {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("iCreate")
            .with_max_level(log::LevelFilter::Info),
    );
    let files = PathBuf::from(text(&mut env, &files));
    let cache = PathBuf::from(text(&mut env, &cache));
    let (Ok(vm), Ok(class)) = (env.get_java_vm(), env.new_global_ref(class)) else {
        return 0;
    };
    let video = video::maker(&mut env)
        .map_err(|e| log::error!("there will be no videos: {e}"))
        .ok();
    let java = Arc::new(Java { vm, class });
    report_panics(java.clone());

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let memory = memory.max(0) as u64;
    // With its smaller versions, a tile takes about 350 KB. All of it is shared with the rest
    // of the system, which ends apps that take too much.
    let gpu_tiles = (memory / 6 / (350 << 10)).clamp(1024, 4096) as u32;
    let requests = java.clone();
    let engine = EngineHandle::spawn(
        instance.clone(),
        EngineConfig {
            interface: app_shell::Interface::Tablet,
            canvas: app_shell::CanvasSize::new(2048, 2048),
            budget: TileBudget {
                gpu_tiles,
                undo_gpu_tiles: 256,
                undo_ram_bytes: (memory / 32).clamp(96 << 20, 384 << 20) as usize,
            },
            present: PresentPreference::Fifo,
            frame_latency: 2,
            session: Some(files.join(format!("session.{}", app_shell::DOCUMENT_EXTENSION))),
            brushes: Some(files.join("brushes")),
            gallery: Some(files.join("gallery")),
            outbox: Some(cache.join("out")),
            video,
            on_request: Box::new(move |request| requests.request(request)),
            bench: None,
            bench_layers: 0,
            on_bench_done: None,
            on_error: Box::new(move |error| {
                log::error!("{error}");
                java.failed(&error);
            }),
        },
    );
    Box::into_raw(Box::new(Host {
        engine,
        instance,
        window: None,
        view: 0,
    })) as jlong
}

/// Otherwise nobody would ever know.
fn report_panics(java: Arc<Java>) {
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}");
        // The search for QR codes gives up like this on odd pictures, and so may the threads that
        // read those for layers, and fonts, which is taken care of.
        let expected = info
            .location()
            .is_some_and(|place| place.file().contains("rqrr"))
            || matches!(std::thread::current().name(), Some("picture" | "fonts"));
        if !expected {
            java.failed(&info.to_string());
        }
    }));
}

fn info(width: jint, height: jint, density: jfloat, refresh_hz: jfloat) -> SurfaceInfo {
    SurfaceInfo {
        width: width.max(1) as u32,
        height: height.max(1) as u32,
        pixels_per_point: density,
        refresh_hz: refresh_hz.max(30.0) as f64,
    }
}

/// # Safety
/// `handle` must come from `nativeCreate`, and all calls must come from the UI thread.
unsafe fn host<'a>(handle: jlong) -> &'a mut Host {
    // SAFETY: guaranteed by the caller. The host is never freed.
    unsafe { &mut *(handle as *mut Host) }
}

/// # Safety
/// See [`host`]. `surface` must be a valid `android.view.Surface`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeSurfaceCreated<'a>(
    env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    view: jint,
    surface: JObject<'a>,
    width: jint,
    height: jint,
    density: jfloat,
    refresh_hz: jfloat,
) {
    // SAFETY: guaranteed by the caller.
    let host = unsafe { host(handle) };
    if host.window.is_some() {
        host.engine.surface_destroyed();
        host.window = None;
    }
    // SAFETY: guaranteed by the caller.
    let window = unsafe { NativeWindow::from_surface(env.get_raw(), surface.as_raw()) };
    let Some(window) = window else {
        log::error!("the Surface has no native window");
        return;
    };
    let raw_window_handle = match window.window_handle() {
        Ok(handle) => handle.as_raw(),
        Err(e) => {
            log::error!("no window handle: {e}");
            return;
        }
    };
    // SAFETY: `host.window` keeps the window alive until the engine has dropped the surface.
    let created = unsafe {
        host.instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
                raw_window_handle,
            })
    };
    match created {
        Ok(surface) => {
            host.engine
                .surface_created(surface, info(width, height, density, refresh_hz));
            host.window = Some(window);
            host.view = view;
        }
        Err(e) => log::error!("could not create a surface: {e}"),
    }
}

/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeSurfaceChanged<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    view: jint,
    width: jint,
    height: jint,
    density: jfloat,
    refresh_hz: jfloat,
) {
    // SAFETY: guaranteed by the caller.
    let host = unsafe { host(handle) };
    if host.view == view && host.window.is_some() {
        host.engine
            .surface_changed(info(width, height, density, refresh_hz));
    }
}

/// Blocks until the surface is no longer in use, as `surfaceDestroyed` requires.
///
/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeSurfaceDestroyed<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    view: jint,
) {
    // SAFETY: guaranteed by the caller.
    let host = unsafe { host(handle) };
    if host.view == view && host.window.is_some() {
        host.engine.surface_destroyed();
        host.window = None;
    }
}

/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativePause<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
) {
    // SAFETY: guaranteed by the caller.
    unsafe { host(handle) }.engine.pause();
}

/// One sample of a pointer. `orientation` is clockwise from the top of the screen, and
/// `nanos` counts from the start of the device.
///
/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativePointer<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    id: jlong,
    tool: jint,
    phase: jint,
    button: jint,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
    tilt: jfloat,
    orientation: jfloat,
    nanos: jlong,
) {
    let tool = match tool {
        0 => Tool::Pen,
        1 => Tool::Eraser,
        2 => Tool::Mouse,
        _ => Tool::Finger,
    };
    let sample = InputSample {
        pointer_id: id as u64,
        tool,
        phase: match phase {
            0 => Phase::Hover,
            1 => Phase::Down,
            2 => Phase::Move,
            3 => Phase::Up,
            _ => Phase::Cancel,
        },
        button: match button {
            1 => PointerButton::Secondary,
            2 => PointerButton::Middle,
            _ => PointerButton::Primary,
        },
        pos: Vec2::new(x, y),
        pressure: if matches!(tool, Tool::Pen | Tool::Eraser) {
            pressure.clamp(0.0, 1.0)
        } else {
            1.0
        },
        tilt,
        // Android's angle says where the tip points: at 0 it is up, so the pen leans down.
        azimuth: orientation + std::f32::consts::FRAC_PI_2,
        timestamp: Duration::from_nanos(nanos.max(0) as u64),
    };
    // SAFETY: guaranteed by the caller.
    unsafe { host(handle) }
        .engine
        .input(InputEvent::Pointer(sample));
}

/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativePointerLeft<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
) {
    // SAFETY: guaranteed by the caller.
    unsafe { host(handle) }
        .engine
        .input(InputEvent::PointerLeft);
}

/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeWheel<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    x: jfloat,
    y: jfloat,
    steps: jfloat,
) {
    // SAFETY: guaranteed by the caller.
    unsafe { host(handle) }.engine.input(InputEvent::Wheel {
        pos: Vec2::new(x, y),
        steps,
        rotate: false,
    });
}

/// `character` is 0 if the key does not write anything.
///
/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeKey<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    character: jint,
    key: jint,
    action: jint,
    shift: jboolean,
) {
    let press = KeyPress {
        text: char::from_u32(character as u32).filter(|c| !c.is_control()),
        key: match key {
            1 => Some(EditKey::Backspace),
            2 => Some(EditKey::Delete),
            3 => Some(EditKey::Left),
            4 => Some(EditKey::Right),
            5 => Some(EditKey::Home),
            6 => Some(EditKey::End),
            7 => Some(EditKey::Enter),
            8 => Some(EditKey::Tab),
            9 => Some(EditKey::Up),
            10 => Some(EditKey::Down),
            _ => None,
        },
        shift: shift != 0,
        action: match action {
            1 => Some(Action::Undo),
            2 => Some(Action::Redo),
            3 => Some(Action::Save),
            4 => Some(Action::UseEraser),
            5 => Some(Action::NextBrush),
            6 => Some(Action::SmallerBrush),
            7 => Some(Action::BiggerBrush),
            8 => Some(Action::Copy(Copying::Layer)),
            9 => Some(Action::Copy(Copying::Cut)),
            10 => Some(Action::Paste),
            11 => Some(Action::Copy(Copying::All)),
            _ => None,
        },
    };
    if press != KeyPress::default() {
        // SAFETY: guaranteed by the caller.
        unsafe { host(handle) }.engine.input(InputEvent::Key(press));
    }
}

/// The numbers are the constants in `NativeEngine`.
///
/// # Safety
/// See [`host`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeFile<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
    command: jint,
    paths: JObjectArray<'a>,
) {
    let count = env.get_array_length(&paths).unwrap_or(0);
    let mut files = Vec::new();
    for i in 0..count {
        if let Ok(path) = env.get_object_array_element(&paths, i) {
            files.push(PathBuf::from(text(&mut env, &path.into())));
        }
    }
    let first = files.first().cloned();
    let command = match (command, first) {
        (0, Some(path)) => FileCommand::Open(path),
        (1, Some(_)) => FileCommand::Import(files),
        (2, Some(_)) => FileCommand::ImportCodes(files),
        (3, Some(path)) => FileCommand::SetTip(path),
        (4, _) => FileCommand::Back,
        (7, Some(path)) => FileCommand::AddPicture(path),
        (8, _) => FileCommand::Copied(Ok(())),
        (9, Some(path)) => FileCommand::Pasted(Ok(Pasted::File(path))),
        (9, None) => FileCommand::Pasted(Err(NOTHING_TO_PASTE.into())),
        (11, Some(path)) => FileCommand::SetReference(path),
        (12, Some(path)) => FileCommand::Shared(path),
        (13, Some(_)) => FileCommand::ImportFonts(files),
        _ => FileCommand::Cancelled,
    };
    // SAFETY: guaranteed by the caller.
    unsafe { host(handle) }.engine.file(command);
}
