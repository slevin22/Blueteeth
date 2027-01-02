# cyw43439-btpatch

Makes voice links (headset microphones) work on the CYW43439, the radio of Pico 2 W boards. Its own firmware crashes when
one starts ([pico-sdk #1461](https://github.com/raspberrypi/pico-sdk/issues/1461)).

- From <https://github.com/coroiu/cyw43439-btpatch>, commit `8379d42` (v0.4.0), `src/` only, unchanged.
- Copyright (c) 2026 Andreas Coroiu, Apache License 2.0 (`LICENSE`).
- Used by `src/audio_patch.c`, which loads it into the radio's memory the first time a microphone is used after a start.

It was made for the radio firmware of pico-sdk 2.1.1. We build with 2.2.0, whose radio firmware is a newer one: the patch
checks the places it changes and writes nothing if they differ.
