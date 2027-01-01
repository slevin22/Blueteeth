# Button profiles

A button profile says what a controller's buttons do. Each of the 17 (A, B, X, Y, LB, RB, LT, RT, Back, Start,
Guide, both stick clicks, the D-pad) can do another one's work, or nothing. Names are the Xbox ones, by position:
A is Cross on a PlayStation controller and B on a Nintendo one.

- **Make one** under Play → Buttons, then **choose it** on the device's page: for every PC, or a certain one.
  Automations can set one while a game runs (docs/automations.md).
- **Triggers** stay analog when they do each other's work. A trigger doing a button's work presses it from half
  way; a button doing a trigger's work pulls it all the way.
- **Works for** Xbox controllers, and PlayStation and Switch controllers as themselves or as an Xbox 360
  controller. Not for one passed through unchanged, and not for keyboards and mice.
- **Quick switches** and automations go by the buttons as they are pressed, before the profile.
- **Used together, Joy-Cons** share one profile.

In the settings: `[button_profiles.<id>]` with `name` and `buttons` (`A = "B"`, `Guide = "none"`), and per device
`buttons = "<id>"` and `[devices."<address>".buttons_on]` with `<computer id> = "<id>"` or `"none"`. The cluster
shares them. The code is `service/devices/src/profile/remap.rs` and `service/src/web/buttons.rs`.
