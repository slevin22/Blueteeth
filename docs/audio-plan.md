# Bluetooth audio: plan

Status: **listening is built (2026-12-31, node firmware 0.24.0), not tried on hardware.** The owner
found the delay acceptable and chose to build it all first and test it in the program itself, so the
test stages in §6 are done there. Since then the owner has heard it: it stuttered, which firmware 0.27.2
mends. **Microphones are built too (2027-01-02, firmware 0.28.0), for Linux PCs only, and untried on
hardware** (§5).

What was built, and where it differs from the plan below:

- The messages are `protocol/tunnel.md` §25. The node's part is `firmware/src/audio.c` and
  `audio_queue.c`, the sound card and encoder `service/devices/src/sound/`.
- The node sends at the pace its queue asks for; the PC's clock is the virtual card's.
- Pico 2 boards and PC nodes play sound, one pair each. The Pico W and the ESP32 don't.
- The PC's volume sets the headphones' own. The other way round the PC's slider doesn't follow: Windows
  doesn't ask a card for a volume it set itself.
- **Sound goes first on the radio** (2027-01-02, firmware 0.27.2). Headphones stuttered: on a Pico 2 node the radio sent
  about a quarter of the sound in time, though the signal was good and nothing was missing from the PC. It gives sound no
  right of way over the rest of its work (scanning, listening for calls, a TV box, Wi-Fi). Measured on one node and one
  pair of headphones, 8 seconds each:

  | | Sent in time |
  |---|---|
  | As it was | 24 % |
  | Broadcom's command 0xFC57 for the headphones' link, as Android and macOS send it | 101 % |
  | All the other work off at once | 101 % |
  | 8 packets in the radio at once instead of 3 | 21 % |
  | No listening for calls | 42 % |
  | No TV box | 26 % |
  | Earlier: less scanning, no sniff mode, Wi-Fi off, all three, every packet type | 19 to 32 % |

  So a Pico node sends that command while sound plays. Measured with a test firmware; the normal one isn't tried yet,
  nor how controllers on the same node fare. Software nodes don't send it: a PC's adapter can be of any make.
- **Pairing during a search** (2027-01-02, firmware 0.27.1, not tried on hardware): a Classic connection waits, up to
  3 seconds, until the radio says the search is over. Before, a software node's adapter refused it (status 0x0c), or
  took it and never connected; that the running search caused the second too is likely, not proven.
- **Choosing its node** (2027-01-02, firmware 0.27.0, not tried on hardware): headphones don't look for a node once dropped,
  so the chosen one calls them (`AUDIO_CALL`), up to 4 times of 5 seconds. Controllers on that node may stutter during a
  call. If none reaches them they stay disconnected until they are switched off and on, or another node is chosen.
- **Connecting when switched on** (2027-01-02, firmware 0.29.0, not tried on hardware): many headphones also say over
  Bluetooth LE that they are on. The nodes know them by name (or address) and the one that hears them best calls them.
  Rules in `service/src/web/switched_on.rs`, matching in `firmware/src/audio_watch.c`. What it can't do:
  - Headphones without an LE signal, or whose signal has no name and another address, aren't recognised. Their page says
    whether they were. The owner's Sony pair showed no LE entry by name in the last diagnostics.
  - Software nodes don't ask for names outside a search, so they know only those that say it unasked.
  - A neighbour's pair of the same model can cause calls in vain, and hides that one's own was switched on while it's near.
- The pairing of a device that plays sound is copied only to nodes that can: others would answer it
  in vain.

## 1. Goal

Headphones, speakers and headsets connect to a node and are an ordinary sound device on the PC they
play on. They're paired once and moved between PCs as controllers are.

**First version: listening only, in good quality.** Microphones come after it, for the reasons in §5.

## 2. What it can't do

- **It lags.** Ordinary Bluetooth headphones are 100 to 250 ms behind with the standard codec (SBC),
  whoever sends the sound: RTINGS measured 113, 173 and 241 ms on three. Blueteeth adds its own
  buffers. Good for music and films (players can shift the picture), poor for shooters and rhythm
  games.
- **A Wi-Fi node needs more buffer.** Wi-Fi hold-ups of 95 to 155 ms have been measured here
  (wifi-latency.md). Sound can't wait like an input can: either it's buffered that much longer, or it
  drops out. USB nodes come first.
- **Moving isn't seamless.** Changing nodes or PCs means connecting again: expect a gap of seconds.
  While sound plays, a node is only changed when the connection is lost.
- **It takes radio time from controllers.** Sound is sent all the time. A node that plays it may make
  its controllers slower. How much is not known; stage 1 measures it.
- **A headset's microphone lowers the sound.** With classic Bluetooth, opening the microphone switches
  the whole headset to phone-call quality in mono. It's so on every PC.
- **No first version on** the Pico W (about 28 KB of memory free), the ESP32 (Wi-Fi dropouts and low
  memory are still open) or consoles.
- **Not planned:** aptX, AAC and LDAC (licences and work), surround sound, the sound of a DualSense.

## 3. What was checked

| Question | Answer |
|---|---|
| Can our Bluetooth library send sound? | Yes: the BTstack version we ship has A2DP, AVRCP, HFP and the SBC codec |
| Can the Pimoroni node? | Yes: [pico-link](https://github.com/coroiu/pico-link) does USB sound to Bluetooth headphones on a Pico Plus 2 W and a Pico 2 W, up to 990 kbit/s. It uses no Wi-Fi and has no controllers beside it |
| Can a PC's Realtek adapter? | The library supports it. Not tried |
| Does the Windows driver carry sound? | Yes, isochronous transfers work in usbip-win2 ([#68](https://github.com/vadimgrn/usbip-win2/issues/68), [#207](https://github.com/vadimgrn/usbip-win2/issues/207)), with one timing rule to follow ([#35](https://github.com/vadimgrn/usbip-win2/issues/35)). A timing fix for sound ([#200](https://github.com/vadimgrn/usbip-win2/issues/200)) came after 0.9.8.1: stage 0 shows whether it's needed |
| Is it safe there? | **Playing: not before 0.9.8.0**, as 0.9.7.8 could crash the PC ([#181](https://github.com/vadimgrn/usbip-win2/issues/181)). We ship 0.9.8.1. **Recording: not yet.** 0.9.8.1 has a confirmed crash when data comes in ([#209](https://github.com/vadimgrn/usbip-win2/issues/209)), seen with exported Bluetooth adapters; the fix was not in a release on 2026-12-31 |
| Microphone on a Pico? | The radio's own firmware crashes ([pico-sdk #1461](https://github.com/raspberrypi/pico-sdk/issues/1461), open since 2023). An unofficial [patch](https://github.com/coroiu/cyw43439-btpatch) exists since December 2026, tried with two headsets |
| Our own USB code? | Refuses isochronous transfers today (`service/devices/src/usbip.rs`): has to be written |
| LE Audio (less delay, better microphone)? | Not with these radios as far as known: it needs Bluetooth 5.2 isochronous channels. Not confirmed for each |

## 4. Design

```
PC plays sound → virtual USB sound card → service: SBC encoder → tunnel → node: A2DP → headphones
headphones' buttons and volume → node → service → media keys and the sound card's volume
```

- **The service encodes, the node only passes it on.** SBC is about 345 kbit/s against 1,536 for plain
  48 kHz stereo, and a node's memory and processor stay free for controllers.
- **One clock.** The service's virtual sound card sets the pace, and the node sends at that pace.
  Nothing has to be resampled.
- **A buffer on the node**, as short as the link allows: short over USB, longer over Wi-Fi. Each
  frame has a number and a time; late ones are dropped, so the delay can't grow. The node reports how
  full its buffer is.
- **Controllers first.** Sound gets its own small queue in the tunnel and never goes ahead of an input
  or a rumble.
- **New tunnel messages** for the sound, its format, start, stop, volume and the buffer. The node says
  in `HELLO` that it can play sound; older nodes and servers are offered none.
- **Where it plays** is the setting `computer`, as for every device. Servers pass sound over the
  encrypted links they have. Consoles aren't offered.
- **Old drivers.** The service checks the version and turns audio off below 0.9.8.0, and says why.
- **The encoder** is either our own in Rust or BTstack's in C. To be decided in stage 2; a
  third-party crate needs the owner's approval.

## 5. Microphones

Built on 2027-01-02 as below. Three things are still against them: the crash in the Windows driver (§3),
the unofficial patch to the Pico's radio, and the quality.

- **Blocked on Windows.** The sound card never gets a microphone there, whatever the setting says, the
  service refuses to turn it on, and the window says why (`carries_microphone` in
  `service/core/src/attach_driver.rs`). Once usbip-win2 has the fix in a release, that function asks for
  its version.
- **Only Pico 2 boards**, with the patch in `firmware/third_party/cyw43439-btpatch` (Apache 2.0). It was
  made for the radio firmware of Pico SDK 2.1.1; ours is from 2.2.0. It should fit, as it changes code in
  the radio's ROM, but nobody has tried. If it doesn't load, the microphone is refused and the rest works.
- **The radio may crash** (once in 15 tries for the patch's author, without a known cause). The node
  restarts then, and is asked for the microphone again at most twice.
- **The voice options of the Bluetooth library change how every Pico 2 node starts its radio**, also
  where no microphone is used. To be watched for in the first test.
- Node: `audio_mic.c`, `audio_patch.c`. Service: `sound/msbc.rs`, `sound/voice.rs`.

How it works:

- Off by default, per headset: **Microphone: off / on**. Off means good sound all the time. Windows and
  games like to open any microphone they find, which would spoil it.
- On: the PC sees a headset. While a program listens, the sound is in phone-call quality (mSBC, 16 kHz).
- Not on a PC's own Realtek adapter yet, which needs no patch.
- A microphone is sensitive: only admins turn it on, and the window shows when it's in use.

## 6. Stages

| Stage | What | Passed when |
|---|---|---|
| **0. Sound card only** | A virtual USB sound card that writes what it gets to a file. No Bluetooth | On Windows and Linux: an hour without a gap, no crash in 200 starts and stops, and controllers on the same PC no slower |
| **1. Radio only** | A test firmware plays a tone to real headphones, from a Pimoroni node and a Realtek adapter, with controllers connected | No dropouts in 10 minutes, and the controllers' delay is known. **It decides whether sound may share a node with controllers** |
| **2. Listening** | Both joined, over USB nodes. Pairing, connecting again, encoder, buffer | Music and a film for an evening without a dropout; the added delay is measured |
| **3. Everyday use** | The window: kind "Audio", where it plays, volume both ways, media buttons, battery where the headset tells it. Moving between PCs | The owner uses it for a week |
| **4. Wi-Fi nodes** | The longer buffer, measured on the owner's network | An evening over Wi-Fi without a dropout |
| **5. Microphones** | §5 | On Linux first: a call of 10 minutes with controllers on the same node. On Windows only after a fixed driver release |

Later, if wanted: LE Audio with a radio that has it, and headphones on a console through a node's USB
(pico-link has a mode for consoles).

**Stage 0 and 1 are small and answer the two risky questions.** If either fails, the plan ends there
with little lost. They don't depend on each other.

## 7. Questions for the owner

1. Is listening only, with a lag of 100 ms and more, useful? If it's mainly for games, this plan
   won't satisfy.
2. Which headphones or speakers are there to test with? Two makes at least.
3. May a node be set aside for sound if stage 1 shows that it slows controllers?
