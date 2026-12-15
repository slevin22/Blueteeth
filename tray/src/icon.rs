//! The tray icon, drawn in code from simple shapes (GUI standards §3.2), so
//! there are no image files and every state is one function call.
//!
//! | State | Shape | Colour |
//! |---|---|---|
//! | Devices connected | ring with a solid centre disc | live (cyan) |
//! | Running, nothing connected | ring | muted |
//! | Checking the service | ring, faint | muted, half strength |
//! | Problem: service down or no node | ring with a gap at the top right | failed (red) |
//!
//! States differ by shape as well as colour, so they read without colour
//! (GUI standards §4.2), and the tooltip says the state in words.

// =============================================================================
// Imports
// =============================================================================

use crate::status::ServiceState;

// =============================================================================
// Constants
// =============================================================================

/// Width and height of the drawn icon, in pixels. Windows scales it to the
/// tray size (16 px at 100%, 24 at 150%, 32 at 200%).
pub const ICON_SIZE: u32 = 32;

// Colour tokens, dark theme (GUI standards §4.2), as red, green, blue.
const MUTED: [u8; 3] = [0xab, 0xb0, 0xc5];
const LIVE: [u8; 3] = [0x60, 0xec, 0xf3];
const FAILED: [u8; 3] = [0xf8, 0x54, 0x52];

// Shape sizes, as fractions of the icon size.
const RING_OUTER: f32 = 0.44;
const RING_WIDTH: f32 = 0.13;
const DISC_RADIUS: f32 = 0.18;

/// Half the angle left out of the ring for a problem, in radians (35°).
const GAP_HALF_ANGLE: f32 = 0.61;
/// Where the gap is centred: top right (screen angles grow clockwise).
const GAP_CENTRE_ANGLE: f32 = -std::f32::consts::FRAC_PI_4;

const FAINT_ALPHA: f32 = 0.5;

// =============================================================================
// Types
// =============================================================================

/// Which icon to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    /// Not asked the service yet.
    Checking,
    /// The service isn't running, or no node is plugged in.
    Problem,
    /// Running, nothing connected.
    Idle,
    /// At least one device connected.
    Connected,
}

// =============================================================================
// Helpers
// =============================================================================

/// How much of a pixel lies inside an edge, given its signed distance
/// inside it (pixels): 1 well inside, 0 well outside, smooth over one pixel.
fn coverage(inside: f32) -> f32 {
    (inside + 0.5).clamp(0.0, 1.0)
}

/// Shortest angle between two angles, in radians (0 to π).
fn angle_between(a: f32, b: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let d = (a - b).rem_euclid(tau);
    d.min(tau - d)
}

// =============================================================================
// Public API
// =============================================================================

impl IconKind {
    /// The icon for a service state.
    #[must_use]
    pub fn for_state(state: &ServiceState) -> Self {
        match state {
            ServiceState::Checking => Self::Checking,
            ServiceState::Unreachable => Self::Problem,
            ServiceState::Running(status) if status.plugged_in_count() == 0 => Self::Problem,
            ServiceState::Running(status) if status.connected_count() > 0 => Self::Connected,
            ServiceState::Running(_) => Self::Idle,
        }
    }
}

/// Draws an icon as RGBA bytes, row by row from the top, `size` by `size`.
#[must_use]
pub fn render(kind: IconKind, size: u32) -> Vec<u8> {
    let (colour, alpha) = match kind {
        IconKind::Checking => (MUTED, FAINT_ALPHA),
        IconKind::Problem => (FAILED, 1.0),
        IconKind::Idle => (MUTED, 1.0),
        IconKind::Connected => (LIVE, 1.0),
    };
    let scale = size as f32;
    let centre = scale / 2.0;
    let outer = RING_OUTER * scale;
    let inner = outer - RING_WIDTH * scale;
    let disc = DISC_RADIUS * scale;

    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - centre;
            let dy = y as f32 + 0.5 - centre;
            let distance = dx.hypot(dy);

            let mut ring = coverage(outer - distance).min(coverage(distance - inner));
            if kind == IconKind::Problem {
                // Distance from the gap's edge, measured along the ring.
                let off = angle_between(dy.atan2(dx), GAP_CENTRE_ANGLE) - GAP_HALF_ANGLE;
                ring = ring.min(coverage(off * distance));
            }
            let centre_disc = if kind == IconKind::Connected {
                coverage(disc - distance)
            } else {
                0.0
            };

            let cover = ring.max(centre_disc) * alpha;
            pixels.extend_from_slice(&colour);
            pixels.push((cover * 255.0).round() as u8);
        }
    }
    pixels
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::indexing_slicing)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::status::Status;

    /// Alpha of the pixel at (x, y).
    fn alpha(pixels: &[u8], x: u32, y: u32) -> u8 {
        pixels[((y * ICON_SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    fn every_icon_is_the_right_size() {
        for kind in [
            IconKind::Checking,
            IconKind::Problem,
            IconKind::Idle,
            IconKind::Connected,
        ] {
            assert_eq!(
                render(kind, ICON_SIZE).len(),
                (ICON_SIZE * ICON_SIZE * 4) as usize
            );
        }
    }

    #[test]
    fn shapes_differ_by_state() {
        let mid = ICON_SIZE / 2;
        let ring_left = 3; // on the ring, left of centre

        let idle = render(IconKind::Idle, ICON_SIZE);
        assert_eq!(alpha(&idle, mid, mid), 0, "idle has an empty centre");
        assert_eq!(alpha(&idle, ring_left, mid), 255);
        assert_eq!(alpha(&idle, 0, 0), 0, "corners stay clear");

        let connected = render(IconKind::Connected, ICON_SIZE);
        assert_eq!(
            alpha(&connected, mid, mid),
            255,
            "connected has a centre disc"
        );

        let checking = render(IconKind::Checking, ICON_SIZE);
        assert!(alpha(&checking, ring_left, mid) < 200, "checking is faint");

        let problem = render(IconKind::Problem, ICON_SIZE);
        assert_eq!(
            alpha(&problem, ring_left, mid),
            255,
            "problem ring is drawn"
        );
        // On the ring at 45° up and right: inside the gap.
        let gap = (mid as f32 + 0.38 * ICON_SIZE as f32 * 0.707) as u32;
        let gap_y = ICON_SIZE - 1 - gap;
        assert_eq!(alpha(&problem, gap, gap_y), 0, "problem ring has a gap");
        assert_eq!(alpha(&idle, gap, gap_y), 255, "idle ring has no gap");
    }

    #[test]
    fn state_picks_the_icon() {
        let mut status = Status::demo();
        assert_eq!(
            IconKind::for_state(&ServiceState::Checking),
            IconKind::Checking
        );
        assert_eq!(
            IconKind::for_state(&ServiceState::Unreachable),
            IconKind::Problem
        );
        assert_eq!(
            IconKind::for_state(&ServiceState::Running(status.clone())),
            IconKind::Connected
        );
        status.devices.clear();
        assert_eq!(
            IconKind::for_state(&ServiceState::Running(status.clone())),
            IconKind::Idle
        );
        status.nodes.clear();
        assert_eq!(
            IconKind::for_state(&ServiceState::Running(status)),
            IconKind::Problem
        );
    }
}
