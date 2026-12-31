//! Console presets (`docs/console-usb-plan.md` §4.1): what a console's node
//! shows itself as, and what the face buttons do there.
//!
//! There is a built-in preset for each console that can work ([`BUILT_IN`]).
//! The settings hold only what the owner changed in one, and the presets they
//! added, each made from a built-in one: "as it was" is leaving the changes
//! out. Each node has a preset by its serial, else [`DEFAULT`], and can have
//! changes of its own to it.
//!
//! - [`ConsolePreset`] is a preset as the settings have it, [`Options`] what
//!   it comes to.
//! - [`Faces`] is what the face buttons go by.

// =============================================================================
// Imports
// =============================================================================

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::pro_button;
use crate::tunnel::message::{setting, NodeSetting, CONSOLE_SLOTS};
use crate::xbox360::button;

// =============================================================================
// Constants
// =============================================================================

/// The preset of a node that has none chosen: the Switch 2's.
pub const DEFAULT: &str = "switch2";

/// The Pro Controllers' grips unless chosen: the firmware's own
/// (`CONSOLE_KINDS_DEFAULT`).
pub const COLOURS: [&str; CONSOLE_SLOTS] = ["#0089eb", "#e63946", "#f6c945", "#2ecc71"];

/// What [`ConsolePreset::faces`] can be. `same`: as
/// `controllers.nintendo_layout`.
const FACES: [&str; 3] = ["same", "label", "position"];

/// The built-in presets, in the window's order.
pub const BUILT_IN: [BuiltIn; 6] = [
    built_in(DEFAULT, "Nintendo Switch 2 or Switch", Kind::Pro),
    built_in("pc", "PC", Kind::Xbox360),
    built_in("ps3", "PlayStation 3", Kind::DualShock3),
    built_in("wiiu", "Wii U", Kind::GameCube),
    built_in("xbox", "Xbox (the first one)", Kind::Xbox),
    built_in("psclassic", "PlayStation Classic", Kind::PsClassic),
];

// =============================================================================
// Types
// =============================================================================

/// What a console's node shows itself as (setting `0x13`'s first byte,
/// `firmware/src/console_kinds.h`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// Wired Pro Controllers.
    #[default]
    Pro = 0,
    /// Wired Xbox 360 controllers, for computers.
    Xbox360 = 1,
    /// A `DualShock` 3.
    DualShock3 = 2,
    /// The Wii U's `GameCube` adapter.
    GameCube = 3,
    /// The original Xbox's controller.
    Xbox = 4,
    /// The `PlayStation` Classic's controller.
    PsClassic = 5,
}

/// One of [`BUILT_IN`].
#[derive(Debug, Clone, Copy)]
pub struct BuiltIn {
    /// What the settings and the window's requests call it.
    pub id: &'static str,
    /// Its console.
    pub name: &'static str,
    /// What its controllers show up as.
    pub kind: Kind,
}

/// A preset as the settings have it: what is as in the built-in one it's made
/// from is left out. A node's own changes to its preset are one too, without
/// `name` and `from`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConsolePreset {
    /// The owner's name for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The built-in one an added preset was made from; empty for a change to
    /// a built-in one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// What the controllers show up as ([`Kind::word`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shows_as: Option<String>,
    /// How many there are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controllers: Option<u8>,
    /// The Pro Controllers' grips, `#rrggbb`, four.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colours: Option<Vec<String>>,
    /// The face buttons: one of [`FACES`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faces: Option<String>,
}

/// What a preset comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Its name.
    pub name: String,
    /// What the controllers show up as.
    pub kind: Kind,
    /// How many there are, never more than [`Kind::most`].
    pub controllers: u8,
    /// Grips, `#rrggbb`.
    pub colours: Vec<String>,
    /// One of [`FACES`].
    pub faces: String,
}

/// What a controller's face buttons go by on a console.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Faces {
    /// It's a Nintendo controller: its labels are elsewhere than an Xbox
    /// one's.
    pub nintendo: bool,
    /// Its controls have a Nintendo controller's buttons by label, not place.
    pub read_by_label: bool,
    /// On the console A is A, wherever it is there; else the bottom one is
    /// the bottom one.
    pub by_label: bool,
    /// What it shows up as there.
    pub kind: Kind,
}

/// Where a face button is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Bottom,
    Right,
    Left,
    Top,
}

// =============================================================================
// Public API
// =============================================================================

impl Kind {
    const ALL: [Self; 6] = [
        Self::Pro,
        Self::Xbox360,
        Self::DualShock3,
        Self::GameCube,
        Self::Xbox,
        Self::PsClassic,
    ];

    /// What the settings call it.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Pro => "pro",
            Self::Xbox360 => "xbox360",
            Self::DualShock3 => "dualshock3",
            Self::GameCube => "gamecube",
            Self::Xbox => "xbox",
            Self::PsClassic => "psclassic",
        }
    }

    fn of_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.word() == word)
    }

    /// The kind with this number, else a Pro Controller.
    #[must_use]
    pub fn of_number(number: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|kind| *kind as u8 == number)
            .unwrap_or_default()
    }

    /// The most one node can be.
    #[must_use]
    pub fn most(self) -> u8 {
        match self {
            Self::Pro | Self::Xbox360 | Self::GameCube => 4,
            Self::DualShock3 | Self::Xbox | Self::PsClassic => 1,
        }
    }

    /// Where its labels A, B, X and Y are; `PlayStation` controllers have
    /// none.
    fn labels(self) -> Option<[Place; 4]> {
        use Place::{Bottom, Left, Right, Top};
        match self {
            Self::Pro => Some([Right, Bottom, Top, Left]),
            Self::Xbox360 | Self::Xbox => Some([Bottom, Right, Left, Top]),
            Self::GameCube => Some([Bottom, Left, Right, Top]),
            Self::DualShock3 | Self::PsClassic => None,
        }
    }
}

const fn built_in(id: &'static str, name: &'static str, kind: Kind) -> BuiltIn {
    BuiltIn { id, name, kind }
}

/// The built-in preset `id` names, if it does.
#[must_use]
pub fn find(id: &str) -> Option<BuiltIn> {
    BUILT_IN.into_iter().find(|preset| preset.id == id)
}

impl BuiltIn {
    /// `grips`: the four grips unless the preset has its own.
    fn options(&self, grips: &[String]) -> Options {
        Options {
            name: self.name.to_owned(),
            kind: self.kind,
            controllers: self.kind.most(),
            colours: grips.to_vec(),
            faces: FACES[0].to_owned(),
        }
    }
}

impl ConsolePreset {
    /// The built-in preset it changes (`id`'s own) or was made from.
    fn base(&self, id: &str) -> BuiltIn {
        find(id).or_else(|| find(&self.from)).unwrap_or(BUILT_IN[0])
    }

    /// What it comes to. `id` is its own. Another version's values that this
    /// one doesn't know are as in the built-in one. `grips` are the players'
    /// colours (`Config::grip_colours`), for a preset without its own.
    #[must_use]
    pub fn options(&self, id: &str, grips: &[String]) -> Options {
        self.over(self.base(id).options(grips))
    }

    /// `base` with what is given here instead.
    #[must_use]
    pub fn over(&self, base: Options) -> Options {
        let shows = self.shows_as.as_deref().and_then(Kind::of_word);
        let kind = shows.unwrap_or(base.kind);
        let given = |own: &Option<String>, base: String| own.clone().unwrap_or(base);
        Options {
            name: given(&self.name, base.name.clone()),
            kind,
            controllers: self
                .controllers
                .unwrap_or_else(|| base.controllers_as(kind))
                .clamp(1, kind.most()),
            colours: self
                .colours
                .clone()
                .filter(|colours| colours_ok(colours))
                .unwrap_or(base.colours),
            faces: given(&self.faces, base.faces),
        }
    }

    /// Whether any option is other than in the built-in one. An added
    /// preset's name is its own, no change.
    #[must_use]
    pub fn changed(&self) -> bool {
        self.shows_as.is_some()
            || self.controllers.is_some()
            || self.colours.is_some()
            || self.faces.is_some()
            || (self.from.is_empty() && self.name.is_some())
    }

    /// Itself with every option as in the built-in preset.
    #[must_use]
    pub fn put_back(&self) -> Self {
        Self {
            name: self.name.clone().filter(|_| !self.from.is_empty()),
            from: self.from.clone(),
            ..Self::default()
        }
    }

    /// Itself without what is as in the built-in preset, if it's valid.
    /// `id` is its own.
    ///
    /// # Errors
    /// The field that isn't valid, and what it must be.
    pub fn checked(
        mut self,
        id: &str,
        grips: &[String],
    ) -> Result<Self, (&'static str, &'static str)> {
        let own = find(id);
        if own.is_some() != self.from.is_empty() || (own.is_none() && find(&self.from).is_none()) {
            return Err(("from", "must be a built-in preset, for an added one only"));
        }
        let base = self.base(id).options(grips);
        self.name = self.name.map(|name| name.trim().to_owned());
        let good = |name: &String| {
            (1..=64).contains(&name.chars().count()) && !name.chars().any(char::is_control)
        };
        if !self.name.as_ref().map_or(own.is_some(), good) {
            return Err(("name", "must be 1 to 64 characters"));
        }
        if own.is_some() {
            self.name = self.name.filter(|name| *name != base.name);
        }
        self.checked_over(&base)
    }

    /// Itself as a node's own changes to its preset, `base`, without what is
    /// as in that, if it's valid.
    ///
    /// # Errors
    /// As [`Self::checked`].
    pub fn checked_own(self, base: &Options) -> Result<Self, (&'static str, &'static str)> {
        if self.name.is_some() || !self.from.is_empty() {
            return Err(("name", "is a preset's, not a node's"));
        }
        self.checked_over(base)
    }

    /// The options' part of [`Self::checked`].
    fn checked_over(mut self, base: &Options) -> Result<Self, (&'static str, &'static str)> {
        let shows = self.shows_as.as_deref();
        if shows.is_some_and(|word| Kind::of_word(word).is_none()) {
            return Err(("shows_as", "must be a kind of controller"));
        }
        let kind = shows.and_then(Kind::of_word).unwrap_or(base.kind);
        if self
            .controllers
            .is_some_and(|n| !(1..=kind.most()).contains(&n))
        {
            return Err(("controllers", "is more than one node can be of that kind"));
        }
        if let Some(colours) = &mut self.colours {
            for colour in colours.iter_mut() {
                *colour = colour.to_ascii_lowercase();
            }
            if !colours_ok(colours) {
                return Err(("colours", "must be four, such as #0089eb"));
            }
        }
        if !self
            .faces
            .as_deref()
            .is_none_or(|faces| FACES.contains(&faces))
        {
            return Err(("faces", "must be same, label or position"));
        }
        self.shows_as = self.shows_as.filter(|_| kind != base.kind);
        self.controllers = self.controllers.filter(|n| *n != base.controllers_as(kind));
        self.colours = self.colours.filter(|colours| *colours != base.colours);
        self.faces = self.faces.filter(|faces| *faces != base.faces);
        Ok(self)
    }

    /// As the window's state has it.
    #[must_use]
    pub fn json(&self, id: &str, grips: &[String]) -> Value {
        let options = self.options(id, grips);
        let mut json = options.json(self.changed());
        json["id"] = id.into();
        json["from"] = self.base(id).id.into();
        json["built_in"] = find(id).is_some().into();
        json["name"] = options.name.into();
        json
    }
}

impl Options {
    /// How many controllers there are if they show up as `kind`: as many as
    /// here, or the most of another kind.
    fn controllers_as(&self, kind: Kind) -> u8 {
        if kind == self.kind {
            self.controllers
        } else {
            kind.most()
        }
    }

    /// As the window's state has them; `changed`: other than in what they're
    /// made from.
    #[must_use]
    pub fn json(&self, changed: bool) -> Value {
        json!({
            "changed": changed,
            "shows_as": self.kind.word(),
            "controllers": self.controllers,
            "colours": self.colours,
            "faces": self.faces,
        })
    }

    /// The colours as red, green, blue.
    #[must_use]
    pub fn rgb(&self) -> [[u8; 3]; CONSOLE_SLOTS] {
        std::array::from_fn(|at| {
            let own = self.colours.get(at).and_then(|colour| rgb(colour));
            own.or_else(|| rgb(COLOURS[at])).unwrap_or_default()
        })
    }

    /// The node's setting for it (`protocol/tunnel.md` §13 key `0x13`).
    #[must_use]
    pub fn setting(&self) -> NodeSetting {
        let mut value = vec![self.kind as u8, self.controllers];
        value.extend(self.rgb().concat());
        NodeSetting {
            key: setting::CONSOLE_KINDS,
            value,
        }
    }
}

impl Faces {
    /// The bit of [`super::PadState::buttons`] for the controls' face button
    /// `from`: the node has those by place, as a Pro Controller's B is at the
    /// bottom.
    pub(super) fn to(self, from: u16) -> u32 {
        let label = match from {
            button::A => 0,
            button::B => 1,
            button::X => 2,
            _ => 3,
        };
        let nintendo = Kind::Pro.labels().unwrap_or(PLACES);
        // Its controls name its places, unless they were read by label.
        let place = if self.nintendo && self.read_by_label {
            nintendo[label]
        } else {
            PLACES[label]
        };
        let labels = if self.nintendo { nintendo } else { PLACES };
        let place = match self.kind.labels().filter(|_| self.by_label) {
            Some(there) => labels
                .iter()
                .position(|at| *at == place)
                .map_or(place, |label| there[label]),
            None => place,
        };
        match place {
            Place::Bottom => pro_button::B,
            Place::Right => pro_button::A,
            Place::Left => pro_button::Y,
            Place::Top => pro_button::X,
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// Where an Xbox controller's A, B, X and Y are.
const PLACES: [Place; 4] = [Place::Bottom, Place::Right, Place::Left, Place::Top];

fn colours_ok(colours: &[String]) -> bool {
    colours.len() == CONSOLE_SLOTS && colours.iter().all(|colour| rgb(colour).is_some())
}

/// `#rrggbb` as red, green, blue.
#[must_use]
pub fn rgb(colour: &str) -> Option<[u8; 3]> {
    let digits = colour.strip_prefix('#').filter(|d| d.len() == 6)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let part = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn grips() -> Vec<String> {
        COLOURS.map(str::to_owned).to_vec()
    }

    #[test]
    fn a_node_nobody_changed_is_as_its_firmware_starts() {
        let options = ConsolePreset::default().options(DEFAULT, &grips());
        let wanted = [
            0, 4, 0x00, 0x89, 0xEB, 0xE6, 0x39, 0x46, 0xF6, 0xC9, 0x45, 0x2E, 0xCC, 0x71,
        ];
        assert_eq!(options.setting().value, wanted);
        for preset in BUILT_IN {
            let options = ConsolePreset::default().options(preset.id, &grips());
            assert_eq!(options.controllers, preset.kind.most(), "{}", preset.id);
            assert_eq!(Kind::of_number(preset.kind as u8), preset.kind);
            assert_eq!(Kind::of_word(preset.kind.word()), Some(preset.kind));
        }
    }

    #[test]
    fn only_what_differs_is_kept_and_it_can_be_put_back() {
        let same = ConsolePreset {
            name: Some("PC".into()),
            shows_as: Some("xbox360".into()),
            controllers: Some(4),
            colours: Some(COLOURS.map(str::to_uppercase).to_vec()),
            faces: Some("same".into()),
            ..ConsolePreset::default()
        };
        let same = same.checked("pc", &grips()).unwrap();
        assert_eq!(same, ConsolePreset::default());
        assert!(!same.changed());

        let added = ConsolePreset {
            name: Some(" Two on the TV ".into()),
            from: DEFAULT.into(),
            controllers: Some(2),
            ..ConsolePreset::default()
        };
        let added = added.checked("0000000a", &grips()).unwrap();
        assert!(added.changed());
        assert_eq!(added.options("0000000a", &grips()).controllers, 2);
        let back = added.put_back();
        assert!(!back.changed());
        assert_eq!(back.options("0000000a", &grips()).name, "Two on the TV");
        assert_eq!(back.options("0000000a", &grips()).controllers, 4);
    }

    #[test]
    fn what_cant_be_is_refused() {
        let refused = |id: &str, patch: Value| {
            let preset: ConsolePreset = serde_json::from_value(patch).unwrap();
            preset.checked(id, &grips()).unwrap_err().0
        };
        assert_eq!(refused("0000000a", json!({"name": "Mine"})), "from");
        assert_eq!(refused("pc", json!({"from": "ps3"})), "from");
        assert_eq!(refused("0000000a", json!({"from": "pc"})), "name");
        assert_eq!(refused("pc", json!({"name": " "})), "name");
        assert_eq!(refused("pc", json!({"shows_as": "ps5"})), "shows_as");
        assert_eq!(refused("ps3", json!({"controllers": 2})), "controllers");
        assert_eq!(refused("pc", json!({"controllers": 0})), "controllers");
        assert_eq!(refused("pc", json!({"colours": ["#0089eb"]})), "colours");
        assert_eq!(refused("pc", json!({"faces": "upside_down"})), "faces");
    }

    #[test]
    fn face_buttons_go_by_place_or_by_label() {
        const ALL: [u16; 4] = [button::A, button::B, button::X, button::Y];
        // The places they come out at: bottom, right, left, top.
        let to = |nintendo, read_by_label, by_label, kind| {
            let faces = Faces {
                nintendo,
                read_by_label,
                by_label,
                kind,
            };
            ALL.map(|from| match faces.to(from) {
                pro_button::B => 'b',
                pro_button::A => 'r',
                pro_button::Y => 'l',
                _ => 't',
            })
            .iter()
            .collect::<String>()
        };
        // An Xbox controller's A, B, X and Y.
        for kind in Kind::ALL {
            assert_eq!(to(false, false, false, kind), "brlt", "{kind:?}");
        }
        assert_eq!(to(false, false, true, Kind::Pro), "rbtl");
        assert_eq!(to(false, false, true, Kind::Xbox360), "brlt");
        assert_eq!(to(false, false, true, Kind::GameCube), "blrt");
        assert_eq!(to(false, false, true, Kind::DualShock3), "brlt");
        // A Nintendo controller's, read by label: A is the right one.
        assert_eq!(to(true, true, false, Kind::Xbox360), "rbtl");
        assert_eq!(to(true, true, true, Kind::Xbox360), "brlt");
        // Read by place: "A" is the bottom one, its B.
        assert_eq!(to(true, false, true, Kind::Xbox360), "rbtl");
        // On a Nintendo console it is itself, whatever is chosen.
        for by_label in [false, true] {
            assert_eq!(to(true, true, by_label, Kind::Pro), "rbtl");
            assert_eq!(to(true, false, by_label, Kind::Pro), "brlt");
        }
    }
}
