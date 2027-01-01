//! Pens through the X Input extension.
//!
//! The server reports them twice: as what they are to those who ask for the device, and as the
//! mouse to everyone else, which includes winit. So they are asked for here on a connection of
//! their own, and the shell has to leave out the mouse wherever it was a pen.

use super::{Output, Pen};
use crate::tilt::tilt_and_azimuth;
use core_engine::PointerButton;
use glam::Vec2;
use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{
    ButtonPressEvent, ConnectionExt as _, Device, DeviceClassData, DeviceId, DeviceType, EventMask,
    Fp3232, ValuatorMode, XIEventMask,
};
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

/// For how long the same thing may still arrive as the mouse.
const ECHO: Duration = Duration::from_secs(1);
const MOST_ECHOES: usize = 2000;

pub struct Pens {
    connection: RustConnection,
    window: Window,
    names: Names,
    pens: HashMap<DeviceId, Known>,
    out: Output,
    moves: VecDeque<(Instant, Vec2)>,
    presses: VecDeque<(Instant, PointerButton, bool)>,
}

/// What the axes that matter are called.
struct Names {
    x: u32,
    pressure: u32,
    tilt_x: u32,
    tilt_y: u32,
}

struct Known {
    pen: Pen,
    pressure: Axis,
    tilt: Option<[Axis; 2]>,
}

/// One of the values of a device. Events only have those that changed.
struct Axis {
    number: u16,
    least: f32,
    most: f32,
    value: f32,
}

impl Axis {
    fn update(&mut self, event: &ButtonPressEvent) {
        let (word, bit) = (self.number as usize / 32, self.number % 32);
        let mask = &event.valuator_mask;
        if mask.get(word).is_none_or(|bits| bits >> bit & 1 == 0) {
            return;
        }
        let before: u32 = mask[..word].iter().map(|bits| bits.count_ones()).sum();
        let before = before + (mask[word] & ((1 << bit) - 1)).count_ones();
        if let Some(value) = event.axisvalues.get(before as usize) {
            self.value = fraction(*value);
        }
    }

    fn share(&self) -> f32 {
        (self.value - self.least) / (self.most - self.least)
    }
}

fn fraction(value: Fp3232) -> f32 {
    (value.integral as f64 + value.frac as f64 / (1u64 << 32) as f64) as f32
}

fn button(number: u32) -> Option<PointerButton> {
    Some(match number {
        1 => PointerButton::Primary,
        2 => PointerButton::Middle,
        3 => PointerButton::Secondary,
        _ => return None,
    })
}

impl Pens {
    pub fn new(window: Window, out: Output) -> Result<Self, Box<dyn Error>> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        connection.xinput_xi_query_version(2, 2)?.reply()?;
        let atom = |name: &str| connection.intern_atom(false, name.as_bytes());
        let (x, pressure) = (atom("Abs X")?, atom("Abs Pressure")?);
        let (tilt_x, tilt_y) = (atom("Abs Tilt X")?, atom("Abs Tilt Y")?);
        let names = Names {
            x: x.reply()?.atom,
            pressure: pressure.reply()?.atom,
            tilt_x: tilt_x.reply()?.atom,
            tilt_y: tilt_y.reply()?.atom,
        };
        // Some drivers add a pen only once it is first used.
        let changes = EventMask {
            deviceid: Device::ALL.into(),
            mask: vec![XIEventMask::HIERARCHY],
        };
        connection
            .xinput_xi_select_events(root, &[changes])?
            .check()?;
        let mut pens = Self {
            connection,
            window,
            names,
            pens: HashMap::new(),
            out,
            moves: VecDeque::new(),
            presses: VecDeque::new(),
        };
        pens.find()?;
        Ok(pens)
    }

    /// Look for pens that are not known yet, and forget those that are gone.
    fn find(&mut self) -> Result<(), Box<dyn Error>> {
        let devices = self
            .connection
            .xinput_xi_query_device(Device::ALL)?
            .reply()?;
        let mut before = std::mem::take(&mut self.pens);
        for device in devices.infos {
            if device.type_ != DeviceType::SLAVE_POINTER {
                continue;
            }
            if let Some(known) = before.remove(&device.deviceid) {
                self.pens.insert(device.deviceid, known);
                continue;
            }
            let axis = |name: u32| {
                device.classes.iter().find_map(|class| match &class.data {
                    DeviceClassData::Valuator(v)
                        if v.label == name && v.mode == ValuatorMode::ABSOLUTE =>
                    {
                        Some(Axis {
                            number: v.number,
                            least: fraction(v.min),
                            most: fraction(v.max),
                            value: fraction(v.value),
                        })
                    }
                    _ => None,
                })
            };
            let pressure = axis(self.names.pressure).filter(|axis| axis.most > axis.least);
            let (Some(_), Some(pressure)) = (axis(self.names.x), pressure) else {
                continue;
            };
            let name = String::from_utf8_lossy(&device.name).to_lowercase();
            let mask =
                XIEventMask::MOTION | XIEventMask::BUTTON_PRESS | XIEventMask::BUTTON_RELEASE;
            let mask = EventMask {
                deviceid: device.deviceid,
                mask: vec![mask],
            };
            let selected = self
                .connection
                .xinput_xi_select_events(self.window, &[mask])?;
            if let Err(e) = selected.check() {
                // It may just have been unplugged.
                log::warn!("could not use the pen {name:?}: {e}");
                continue;
            }
            log::info!("pen: {name:?}");
            let tilt = axis(self.names.tilt_x).zip(axis(self.names.tilt_y));
            let new = Known {
                pen: Pen::new(device.deviceid as u32, name.contains("eraser")),
                pressure,
                tilt: tilt.map(|(x, y)| [x, y]),
            };
            self.pens.insert(device.deviceid, new);
        }
        for mut gone in before.into_values() {
            gone.pen.leave(&mut self.out, 0);
        }
        Ok(())
    }

    pub fn update(&mut self) {
        loop {
            match self.connection.poll_for_event() {
                Ok(Some(event)) => self.event(event),
                Ok(None) => break,
                Err(e) => {
                    log::debug!("no more pens: {e}");
                    break;
                }
            }
        }
        while self.moves.len() > MOST_ECHOES
            || self
                .moves
                .front()
                .is_some_and(|(at, _)| at.elapsed() > ECHO)
        {
            self.moves.pop_front();
        }
        while self
            .presses
            .front()
            .is_some_and(|(at, ..)| at.elapsed() > ECHO)
        {
            self.presses.pop_front();
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::XinputHierarchy(_) => {
                if let Err(e) = self.find() {
                    log::warn!("could not look for pens: {e}");
                }
            }
            Event::XinputMotion(event) => self.pen(&event, None),
            Event::XinputButtonPress(event) => self.pen(&event, Some(true)),
            Event::XinputButtonRelease(event) => self.pen(&event, Some(false)),
            _ => {}
        }
    }

    fn pen(&mut self, event: &ButtonPressEvent, pressed: Option<bool>) {
        let Some(device) = self.pens.get_mut(&event.deviceid) else {
            return;
        };
        // As winit does it, since these are compared.
        let pixels = |value: i32| (value as f64 / 65536.0) as f32;
        let pos = Vec2::new(pixels(event.event_x), pixels(event.event_y));
        device.pressure.update(event);
        let pen = &mut device.pen;
        pen.pos = pos;
        pen.pressure = device.pressure.share();
        if let Some(tilt) = &mut device.tilt {
            tilt.iter_mut().for_each(|axis| axis.update(event));
            (pen.tilt, pen.azimuth) = tilt_and_azimuth(tilt[0].value, tilt[1].value);
        }
        let now = Instant::now();
        self.moves.push_back((now, pos));
        let Some(pressed) = pressed else {
            pen.moved(&mut self.out, event.time);
            return;
        };
        if let Some(button) = button(event.detail) {
            self.presses.push_back((now, button, pressed));
            pen.press(&mut self.out, event.time, button, pressed);
        }
    }

    /// Afterwards everything is here that the server sent before what winit just handed on.
    fn catch_up(&mut self) {
        if self.pens.is_empty() {
            // Only to find new ones, which is not worth a wait.
            self.update();
            return;
        }
        if let Ok(cookie) = self.connection.get_input_focus() {
            let _ = cookie.reply();
        }
        self.update();
    }

    pub fn moved(&mut self, pos: Vec2) -> bool {
        self.catch_up();
        self.moves.iter().any(|(_, moved)| *moved == pos)
    }

    pub fn pressed(&mut self, button: PointerButton, pressed: bool) -> bool {
        self.catch_up();
        let found = self
            .presses
            .iter()
            .position(|(_, b, p)| (*b, *p) == (button, pressed));
        found.and_then(|i| self.presses.remove(i)).is_some()
    }
}
