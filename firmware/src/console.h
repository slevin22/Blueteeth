/*
 * Line-based serial console for M1: scanning, pairing, bond copy between
 * nodes, and radio control. Type `help` for the commands.
 */

#ifndef CONSOLE_H
#define CONSOLE_H

// =============================================================================
// Public API
// =============================================================================

// Starts reading stdin on the BTstack run loop.
void console_init(void);

#endif // CONSOLE_H
