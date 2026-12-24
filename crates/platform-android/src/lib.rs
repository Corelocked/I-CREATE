//! Android entry points, called by the Kotlin activity that arrives in Milestone 3.
//! For now this covers the surface lifecycle; stylus and touch input come with the activity.

#![cfg(target_os = "android")]

use app_shell::{EngineConfig, EngineHandle, SurfaceInfo};
use gpu_renderer::{PresentPreference, TileBudget, wgpu};
use jni_sys::{JNIEnv, jclass, jfloat, jint, jlong, jobject};
use ndk::native_window::NativeWindow;
use raw_window_handle::{AndroidDisplayHandle, HasWindowHandle, RawDisplayHandle};

struct Host {
    engine: EngineHandle,
    instance: wgpu::Instance,
    /// Held until the engine has let go of the surface created from it.
    window: Option<NativeWindow>,
}

fn info(width: jint, height: jint, density: jfloat, refresh_hz: jfloat) -> SurfaceInfo {
    SurfaceInfo {
        width: width.max(1) as u32,
        height: height.max(1) as u32,
        pixels_per_point: density,
        refresh_hz: refresh_hz as f64,
    }
}

/// Returns a handle for the other calls. Release it with `nativeDestroy`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_icreate_NativeEngine_nativeCreate(
    _env: *mut JNIEnv,
    _class: jclass,
    canvas_width: jint,
    canvas_height: jint,
    max_tiles: jint,
) -> jlong {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("i-create")
            .with_max_level(log::LevelFilter::Info),
    );
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let engine = EngineHandle::spawn(
        instance.clone(),
        EngineConfig {
            canvas: app_shell::CanvasSize::new(
                canvas_width.max(1) as u32,
                canvas_height.max(1) as u32,
            ),
            budget: TileBudget {
                gpu_tiles: max_tiles.max(1) as u32,
                // About 128 MB.
                undo_gpu_tiles: 384,
                undo_ram_bytes: 256 << 20,
            },
            present: PresentPreference::Fifo,
            frame_latency: 1,
            session: None,
            brushes: None,
            on_request: Box::new(|request| log::warn!("not supported yet: {request:?}")),
            bench: None,
            bench_layers: 0,
            on_bench_done: None,
            on_error: Box::new(|error| log::error!("{error}")),
        },
    );
    Box::into_raw(Box::new(Host {
        engine,
        instance,
        window: None,
    })) as jlong
}

/// # Safety
/// `handle` must come from `nativeCreate` and not be destroyed yet, `surface` must be a valid
/// `android.view.Surface`, and all calls must come from the UI thread.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeSurfaceCreated(
    env: *mut JNIEnv,
    _class: jclass,
    handle: jlong,
    surface: jobject,
    width: jint,
    height: jint,
    density: jfloat,
    refresh_hz: jfloat,
) {
    // SAFETY: guaranteed by the caller.
    let host = unsafe { &mut *(handle as *mut Host) };
    // SAFETY: guaranteed by the caller.
    let Some(window) = (unsafe { NativeWindow::from_surface(env, surface) }) else {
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
    // SAFETY: `host.window` keeps the window alive until `nativeSurfaceDestroyed` or
    // `nativeDestroy` has waited for the engine to drop the surface.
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
        }
        Err(e) => log::error!("could not create a surface: {e}"),
    }
}

/// # Safety
/// See `nativeSurfaceCreated`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeSurfaceChanged(
    _env: *mut JNIEnv,
    _class: jclass,
    handle: jlong,
    width: jint,
    height: jint,
    density: jfloat,
    refresh_hz: jfloat,
) {
    // SAFETY: guaranteed by the caller.
    let host = unsafe { &*(handle as *const Host) };
    host.engine
        .surface_changed(info(width, height, density, refresh_hz));
}

/// Blocks until the surface is no longer in use, as `surfaceDestroyed` requires.
///
/// # Safety
/// See `nativeSurfaceCreated`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeSurfaceDestroyed(
    _env: *mut JNIEnv,
    _class: jclass,
    handle: jlong,
) {
    // SAFETY: guaranteed by the caller.
    let host = unsafe { &mut *(handle as *mut Host) };
    host.engine.surface_destroyed();
    host.window = None;
}

/// # Safety
/// See `nativeSurfaceCreated`. `handle` is invalid afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_icreate_NativeEngine_nativeDestroy(
    _env: *mut JNIEnv,
    _class: jclass,
    handle: jlong,
) {
    // SAFETY: guaranteed by the caller. `Host` drops the engine, which joins the render
    // thread, before it drops the window.
    drop(unsafe { Box::from_raw(handle as *mut Host) });
}
