//! How nodes and devices look in the window: a node's icon and colour, and a
//! colour gradient for a device.
//!
//! - `PATCH /api/v1/nodes/<serial>/look` `{"icon", "color"}`: for a node; a
//!   field left out stays, an empty one is as it was at first.
//! - `gradient` in `PATCH /api/v1/devices/<address>`: `{"angle", "stops":
//!   [{"at", "color"}]}`, or `null` for none.
//! - The state's `looks`: `{"nodes": {serial: {"icon", "color"}}, "gradients":
//!   {address: {"angle", "stops"}}}`, for those of other servers too.
//!
//! Both are sections of the settings of their own, not fields of a node's or
//! a device's: an older version couldn't read those then. It keeps showing
//! the device's plain colour, which is the gradient's first; once that is
//! changed without the gradient, the gradient is over.

// =============================================================================
// Imports
// =============================================================================

pub use blueteeth_config::looks::{is_color, looks_json, Gradient, NodeLook, Stop};
use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::Shared;

// =============================================================================
// Constants
// =============================================================================

// =============================================================================
// Types
// =============================================================================

// =============================================================================
// Helpers
// =============================================================================

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// `PATCH /api/v1/nodes/<serial>/look`.
    ///
    /// # Errors
    /// [`Refused`]: 400 for what isn't valid, 404 for no such node.
    pub fn set_node_look(&self, serial: &str, body: &[u8]) -> Result<Value, Refused> {
        let patch: Value =
            serde_json::from_slice(body).map_err(|_| refused(400, "send an icon or a color"))?;
        let nodes = &self.recent_state()["nodes"];
        if !super::plays::list(nodes)
            .iter()
            .any(|n| n["serial"] == serial)
        {
            return Err(refused(404, "There's no such node"));
        }
        self.edit_settings(|c| c.patch_node_look(serial, &patch))?;
        log::info!("window: node {serial}: icon or colour changed");
        Ok(json!({ "applies": "now" }))
    }
}
