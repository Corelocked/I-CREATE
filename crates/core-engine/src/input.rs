use glam::Vec2;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Pen,
    /// The eraser end of a pen, or a pen with its eraser button held.
    Eraser,
    Finger,
    Mouse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// In range but not touching. Only pens report this.
    Hover,
    Down,
    Move,
    Up,
    /// The system took the pointer away (for example a detected palm).
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Primary,
    Secondary,
    Middle,
}

/// One pointer sample, as delivered by any platform.
#[derive(Clone, Copy, Debug)]
pub struct InputSample {
    pub pointer_id: u64,
    pub tool: Tool,
    pub phase: Phase,
    pub button: PointerButton,
    /// Physical pixels, origin at the top left of the surface.
    pub pos: Vec2,
    /// 0..=1. Devices without pressure report 1.
    pub pressure: f32,
    /// Radians from perpendicular; 0 is upright.
    pub tilt: f32,
    /// Radians, direction the pen leans towards.
    pub azimuth: f32,
    /// Monotonic, from a per-session origin shared by all pointers.
    pub timestamp: Duration,
}
