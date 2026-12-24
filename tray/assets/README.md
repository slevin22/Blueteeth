# Letters for the pop-up

`inter-medium-32.bin` is the Inter typeface (Medium), drawn at 32 pixels, for
the quick switch pop-up (`src/popup.rs`): the tray has no text drawing of its
own. It holds U+0020–007E, U+00A0–017F and – — ’ … → □.

Little endian: the number of letters (2 bytes), the ascent and the line height
in pixels (1 byte each); for each letter its code point (2 bytes), advance in
quarter pixels, left (signed), top, width and height (1 byte each); then every
letter's pixels, one byte each (0 clear, 255 solid), row by row.

Inter: Copyright 2016 The Inter Project Authors
(https://github.com/rsms/inter), SIL Open Font License 1.1
(https://openfontlicense.org), in `Inter-OFL.txt` and in every package's
third-party licences.
