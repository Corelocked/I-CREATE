//! Pens through the tablet protocol of Wayland, on the connection that winit has opened.
//!
//! winit sleeps through everything that is not for itself, so a thread waits for the pens.

use super::{Output, Pen};
use crate::tilt::tilt_and_azimuth;
use core_engine::PointerButton;
use glam::Vec2;
use rustix::event::{PollFd, PollFlags, poll};
use std::error::Error;
use std::ffi::c_void;
use std::io::{ErrorKind, PipeReader, PipeWriter};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use wayland_backend::client::{Backend, ObjectId, WaylandError};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2::ZwpTabletManagerV2,
    zwp_tablet_pad_group_v2::{self, ZwpTabletPadGroupV2},
    zwp_tablet_pad_ring_v2::ZwpTabletPadRingV2,
    zwp_tablet_pad_strip_v2::ZwpTabletPadStripV2,
    zwp_tablet_pad_v2::{self, ZwpTabletPadV2},
    zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{self, ButtonState, Capability, Type, ZwpTabletToolV2},
    zwp_tablet_v2::ZwpTabletV2,
};

/// Names of the buttons on the side, from the kernel.
const STYLUS: u32 = 0x14B;
const STYLUS_2: u32 = 0x14C;

pub struct Pens {
    /// Pixels for each unit of the display server, as bits.
    scale: Arc<AtomicU64>,
    /// Closing this ends the thread.
    stop: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

struct State {
    surface: ObjectId,
    out: Output,
    tools: Vec<Known>,
    shapes: Option<WpCursorShapeManagerV1>,
    scale: Arc<AtomicU64>,
    /// How many there were, to tell them apart.
    count: u32,
}

/// Changes arrive one by one, and count together once all are there.
struct Known {
    tool: ZwpTabletToolV2,
    shape: Option<WpCursorShapeDeviceV1>,
    pen: Pen,
    has_pressure: bool,
    /// Whether it is over the picture, and not over the frame of the window or elsewhere.
    here: bool,
    moved: bool,
    presses: Vec<(PointerButton, bool)>,
    leaves: bool,
}

impl Pens {
    /// Both pointers have to be valid for as long as this exists.
    pub fn new(
        display: NonNull<c_void>,
        surface: NonNull<c_void>,
        out: Output,
    ) -> Result<Self, Box<dyn Error>> {
        // SAFETY: winit keeps the connection open for longer than the window, which has to
        // outlive this.
        let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        // SAFETY: it belongs to the window, which is still there, and is a surface.
        let surface = unsafe {
            ObjectId::from_ptr(
                wayland_client::protocol::wl_surface::WlSurface::interface(),
                surface.as_ptr().cast(),
            )
        }?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let handle = queue.handle();
        let tablets: ZwpTabletManagerV2 = globals.bind(&handle, 1..=1, ())?;
        let scale = Arc::new(AtomicU64::new(1f64.to_bits()));
        let mut state = State {
            surface,
            out,
            tools: Vec::new(),
            shapes: globals.bind(&handle, 1..=1, ()).ok(),
            scale: scale.clone(),
            count: 0,
        };
        for global in globals.contents().clone_list() {
            if global.interface == WlSeat::interface().name {
                let seat: WlSeat = globals.registry().bind(global.name, 1, &handle, ());
                tablets.get_tablet_seat(&seat, &handle, ());
            }
        }
        queue.roundtrip(&mut state)?;
        let (stopped, stop) = std::io::pipe()?;
        let thread = std::thread::Builder::new()
            .name("pens".into())
            .spawn(move || {
                if let Err(e) = wait(&mut queue, &mut state, &stopped) {
                    log::warn!("no more pens: {e}");
                }
            })?;
        Ok(Self {
            scale,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn update(&self, scale: f64) {
        self.scale.store(scale.to_bits(), Ordering::Relaxed);
    }
}

impl Drop for Pens {
    fn drop(&mut self) {
        self.stop = None;
        // The connection may be closed afterwards.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Hand on what pens do until the other end of `stopped` is closed.
fn wait(
    queue: &mut EventQueue<State>,
    state: &mut State,
    stopped: &PipeReader,
) -> Result<(), Box<dyn Error>> {
    loop {
        queue.dispatch_pending(state)?;
        queue.flush()?;
        // There is none if something arrived in the meantime.
        let Some(reading) = queue.prepare_read() else {
            continue;
        };
        let socket = reading.connection_fd();
        let mut both = [
            PollFd::new(&socket, PollFlags::IN),
            PollFd::new(stopped, PollFlags::IN),
        ];
        match poll(&mut both, None) {
            Err(rustix::io::Errno::INTR) => continue,
            result => result?,
        };
        let [arrived, ended] = both.map(|fd| !fd.revents().is_empty());
        if ended {
            return Ok(());
        }
        if arrived {
            // winit and the graphics driver read from it as well. Whoever comes first does it
            // for all of them, and there is nothing left for the others.
            match reading.read() {
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                result => {
                    result?;
                }
            }
        }
    }
}

impl Known {
    fn frame(&mut self, out: &mut Output, time: u32) {
        let (moved, presses) = (
            std::mem::take(&mut self.moved),
            std::mem::take(&mut self.presses),
        );
        if self.here {
            if moved {
                self.pen.moved(out, time);
            }
            for (button, pressed) in presses {
                self.pen.press(out, time, button, pressed);
            }
        }
        if std::mem::take(&mut self.leaves) && self.here {
            self.here = false;
            self.pen.leave(out, time);
        }
    }
}

impl Dispatch<ZwpTabletToolV2, ()> for State {
    fn event(
        state: &mut Self,
        tool: &ZwpTabletToolV2,
        event: zwp_tablet_tool_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_tablet_tool_v2::Event;
        let Some(index) = state.tools.iter().position(|known| known.tool == *tool) else {
            return;
        };
        let known = &mut state.tools[index];
        match event {
            Event::Type { tool_type } => {
                let eraser = tool_type == WEnum::Value(Type::Eraser);
                state.count += 1;
                known.pen = Pen::new(state.count, eraser);
                log::info!("pen: {tool_type:?}");
            }
            Event::Capability { capability } => {
                known.has_pressure |= capability == WEnum::Value(Capability::Pressure);
            }
            Event::ProximityIn {
                serial, surface, ..
            } => {
                known.here = surface.id().as_ptr() == state.surface.as_ptr();
                known.pen.pressure = if known.has_pressure { 0.0 } else { 1.0 };
                if let Some(shape) = &known.shape {
                    shape.set_shape(serial, Shape::Default);
                }
            }
            Event::ProximityOut => known.leaves = true,
            Event::Down { .. } => known.presses.push((PointerButton::Primary, true)),
            Event::Up => known.presses.push((PointerButton::Primary, false)),
            Event::Motion { x, y } => {
                let scale = f64::from_bits(state.scale.load(Ordering::Relaxed));
                known.pen.pos = Vec2::new((x * scale) as f32, (y * scale) as f32);
                known.moved = true;
            }
            Event::Pressure { pressure } => {
                known.pen.pressure = pressure as f32 / 65535.0;
                known.moved = true;
            }
            Event::Tilt { tilt_x, tilt_y } => {
                (known.pen.tilt, known.pen.azimuth) =
                    tilt_and_azimuth(tilt_x as f32, tilt_y as f32);
                known.moved = true;
            }
            Event::Button { button, state, .. } => {
                let button = match button {
                    // The same as on X11.
                    STYLUS => PointerButton::Middle,
                    STYLUS_2 => PointerButton::Secondary,
                    _ => return,
                };
                let pressed = state == WEnum::Value(ButtonState::Pressed);
                known.presses.push((button, pressed));
            }
            Event::Frame { time } => known.frame(&mut state.out, time),
            Event::Removed => {
                let mut known = state.tools.swap_remove(index);
                if known.here {
                    known.pen.leave(&mut state.out, 0);
                }
                if let Some(shape) = known.shape {
                    shape.destroy();
                }
                known.tool.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTabletSeatV2, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpTabletSeatV2,
        event: zwp_tablet_seat_v2::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let zwp_tablet_seat_v2::Event::ToolAdded { id } = event {
            let shapes = state.shapes.as_ref();
            state.tools.push(Known {
                shape: shapes.map(|shapes| shapes.get_tablet_tool_v2(&id, handle, ())),
                tool: id,
                pen: Pen::new(0, false),
                has_pressure: false,
                here: false,
                moved: false,
                presses: Vec::new(),
                leaves: false,
            });
        }
    }

    event_created_child!(State, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, ()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, ()),
    ]);
}

// Nobody needs the buttons of the tablet itself, but they are announced anyway.
impl Dispatch<ZwpTabletPadV2, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpTabletPadV2,
        _: zwp_tablet_pad_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(State, ZwpTabletPadV2, [
        zwp_tablet_pad_v2::EVT_GROUP_OPCODE => (ZwpTabletPadGroupV2, ()),
    ]);
}

impl Dispatch<ZwpTabletPadGroupV2, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpTabletPadGroupV2,
        _: zwp_tablet_pad_group_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(State, ZwpTabletPadGroupV2, [
        zwp_tablet_pad_group_v2::EVT_RING_OPCODE => (ZwpTabletPadRingV2, ()),
        zwp_tablet_pad_group_v2::EVT_STRIP_OPCODE => (ZwpTabletPadStripV2, ()),
    ]);
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore ZwpTabletManagerV2);
delegate_noop!(State: ignore ZwpTabletV2);
delegate_noop!(State: ignore ZwpTabletPadRingV2);
delegate_noop!(State: ignore ZwpTabletPadStripV2);
delegate_noop!(State: ignore WpCursorShapeManagerV1);
delegate_noop!(State: ignore WpCursorShapeDeviceV1);
