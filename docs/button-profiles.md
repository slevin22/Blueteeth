# Button profiles

A button profile says what a controller's buttons do. Each of the 17 (A, B, X, Y, LB, RB, LT, RT, Back, Start,
Guide, both stick clicks, the D-pad) can do another one's work, or nothing. Names are the Xbox ones, by position:
A is Cross on a PlayStation controller and B on a Nintendo one.

- **Make one** under Play → Controls, then **choose it** on the device's page: for every PC, or a certain one.
  Automations can set one while a game runs (docs/automations.md).
- **Triggers** stay analog when they do each other's work. A trigger doing a button's work presses it from half
  way; a button doing a trigger's work pulls it all the way.
- **Works for** Xbox controllers, and PlayStation and Switch controllers as themselves or as an Xbox 360
  controller. Not for one passed through unchanged, and not for keyboards and mice.
- **Turbo:** a button presses itself 2 to 20 times a second while it's held.
- **Macro:** pressing a button plays up to 32 steps, each holding one or more buttons for 20 to 5000 ms and then
  waiting. It plays once, to its end, also when the button is let go, and the button does nothing else. Sticks
  can't be in one. Many online games forbid turbo and macros.
- **Quick switches** and automations go by the buttons as they are pressed, before the profile.
- **Used together, Joy-Cons** share one profile.
- **On a TV box** a controller is a remote, and each device has its own list of what its buttons do there
  (`tv_keys` in its settings, such as `"pad:LB" = "media:009C"`; the TV box's page under Devices). The profile counts first. It works
  for Bluetooth remotes and keyboards too, whose buttons are found by pressing them.

In the settings: `[button_profiles.<id>]` with `name`, `buttons` (`A = "B"`, `Guide = "none"`), `turbo` (`RT = 10`)
and `macros` (`Y = [{ buttons = ["X"], hold = 50, wait = 100 }]`), and per device
`buttons = "<id>"` and `[devices."<address>".buttons_on]` with `<computer id> = "<id>"` or `"none"`. The cluster
shares them. The code is `remap.rs` and `actions.rs` in `service/devices/src/profile/`, and `service/src/web/buttons.rs`.
