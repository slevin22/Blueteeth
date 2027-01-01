# The touchpad of a PlayStation controller

A DualSense or DualShock 4 shown as itself gives games its touchpad as it is. Shown as an Xbox 360 controller, or
playing on a console, there is no touchpad to give, so it does something else. That is chosen in Settings →
Controllers, and for one controller on its device page.

| Choice | What it does |
|---|---|
| Mouse (`mouse`) | Slide to move, tap or press to click, two fingers to right-click and to scroll. Computers only |
| Right stick (`stick`) | Slide to move the camera, as fast as the finger goes. Pressing is View (−) |
| A button in each corner (`corners`) | Pressing each corner is a button |
| Swipes press buttons (`swipes`) | A one-finger swipe presses a button once. Pressing is View (−) |
| One button (`button`) | Pressing is View (−), and touching does nothing: as before there was a choice |
| Nothing (`off`) | |

- **On a computer** it's a mouse until told otherwise. That counts for this PC, and for a node set up as a PC's
  controllers (docs/console-usb-plan.md).
- **On any other console** it's the right stick. A console takes no mouse from Blueteeth.
- **Two fingers swiped together** can be a quick switch (docs/quick-switching.md), so a swipe moves the controller from
  the PC to the Switch and back. That works whatever else the touchpad does, also on a controller shown as itself. On
  a mouse only left and right count, as up and down scroll.

## Sensitivity

The mouse, the right stick and the swipes each have their own, 50 % until told otherwise. At 100 % the pointer goes
twice as far for the same slide, the stick is pushed twice as easily, and half as long a swipe counts. Corners and the
one button are pressed, so they have none. Two-finger swipes are the same at every setting.

## Glide at edge

Off (0 %) until told otherwise. Set to 5 to 40 %, that much of the pad on each side is its edge. A finger that slides
into it and stays keeps the pointer moving, or the right stick pushed, the way it was going, until it lifts or slides
back. It goes on about as fast as the finger came, within limits, and by the sensitivity. A finger that lands at the
edge doesn't glide, so a thumb resting there does nothing.

## Limits

- **Games and the mouse:** some games change between mouse and controller prompts, or ignore one while the other is in
  use. Choose the right stick for those.
- **A node as a PC's controllers** needs node firmware 0.23.0 to be a mouse. With older firmware the touchpad is the
  right stick there. From 0.23.0 the PC sees such a node as a new device, a mouse included, whether or not a
  touchpad uses it.
- **A Switch** has no way to take a pointer from a controller: the right stick is a stick, not a cursor.
- **Capture** exists on consoles only: an Xbox 360 controller on a PC has no such button.

## How it works

`service/devices/src/touchpad.rs` reads the touches of each report, with the node's timestamps, and says what they do. The
service adds that to the report after the button profile. `service/devices/src/touch_mouse.rs` is the virtual USB mouse on this
computer: one for all controllers, plugged in with the first that uses it and out a minute after the last.

To a console's node the mouse's movement goes as running totals in `CONSOLE_INPUT` (protocol/tunnel.md §23.1), so a lost
message loses no movement, and its buttons as two button bits no other controller uses.

In the settings: `[controllers.touchpad]` with `computer`, `console`, the table `sensitivity` (`mouse`, `stick` and
`swipes`, 5 to 100 percent in steps of 5; 50 is usual), `glide` (0 to 40, in steps of 5), and the tables `corners`
(`top_left`, `top_right`, `bottom_left`, `bottom_right`) and `swipes` (`up`, `down`, `left`, `right`), whose values are
button names (docs/button-profiles.md), `Share` for Capture, or `none`. Per device: `touchpad`, `touchpad_console`, and the table
`touchpad_own` with any of `sensitivity`, `glide`, `corners` and `swipes`; what it lacks follows the settings.
