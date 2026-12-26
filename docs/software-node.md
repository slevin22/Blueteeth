# A PC's own Bluetooth adapter as a node (the software node)

A spare USB Bluetooth adapter on a PC that runs Blueteeth can be a node too, with no Pico. A small
program, the **software node** (`blueteeth-pc`), runs the adapter, and the service starts it like
any other node. It works on Windows and Linux. The PC keeps its own Bluetooth on its other adapter,
if it has one.

The software node is for personal, non-commercial use only (its Bluetooth library's licence; see
the README's Licence).

## Adapters that work

Any USB adapter with a **Realtek RTL8761B** chip (RTL8761BU, RTL8761BUV) and one of these USB IDs:

| USB ID | Sold as | Tried with Blueteeth |
|---|---|---|
| `2C0A:8761` | [amazon.com/dp/B0F1G6XT38](https://www.amazon.com/dp/B0F1G6XT38) | Yes, on Windows: pairs and reconnects Xbox controllers (Bluetooth LE) and Switch Pro controllers (Classic), about 67 reports a second |
| `14B0:047A` | an unbranded "Generic Bluetooth Adapter" | Yes, on Windows: runs as a node |
| `0BDA:8771` | many unbranded "Bluetooth 5.0" and "5.1" adapters (Realtek's own ID) | Not yet |
| `2357:0604` | TP-Link UB500 | Not yet |
| `0B05:190E` | ASUS USB-BT500 | Not yet |
| `7392:C611` | Edimax BT-8500 | Not yet |
| `2B89:8761` | UGREEN | Not yet |
| `2550:8761`, `6655:8771` | other brands | Not yet |

The ones marked "Not yet" are those Linux's own driver lists for this chip, so they should work.

- **Makers change the chip inside a product and can keep its USB ID.** Blueteeth asks the chip what
  it is before it loads any firmware. If it's an RTL8761C ("Bluetooth 5.3" and later) or RTL8761A,
  the node doesn't start and the Nodes page says why.
- Adapters with Broadcom, CSR, Intel, MediaTek or other Realtek chips aren't supported.
- Update an Xbox controller's own firmware first. Before an update, the one tested advertised too
  briefly to reconnect reliably through this adapter.

## Set it up

1. Plug the adapter into the PC that runs Blueteeth.
2. In the window on that PC, open **Nodes**. The adapter is listed at the bottom, under **Bluetooth
   adapters**. In a cluster, any server's window lists it, beside that PC's name (0.6.1 or later on both).
3. Press **Use as a node**, then **Use it**.

It then appears on the Nodes page like a node on USB, takes the shared address, and pairs and plays
like any other node. It has the PC's name until you give it another. The same place has **Stop**, **Restart**, **Stop using** and **Give back**.

**On Windows**, Blueteeth gives the adapter Windows' own WinUSB driver, signed with a certificate
made on your PC. **Give back to Windows** removes both.

**On Linux**, nothing is installed. The adapter is taken from Linux's own Bluetooth driver (`btusb`)
while the node runs. **Stop using** and **Give back to Linux** both hand it back.

- The package lets only the service's own account (`blueteeth`) open these adapters.
- Linux names an adapter by the port it's in. Move it to another port and it's a new adapter to
  Blueteeth: press **Use as a node** again there.
- **How far this is tested:** with an emulated adapter on a real Linux USB stack (starting, loading
  the firmware, changing the address, unplugging, giving back), not yet with a real adapter or a
  controller.

## By hand

The window writes `adapters.toml`, beside the service's `config.toml`. To run your own build of the
node (`firmware/pc/README.md`), add the adapter there. **Not with the Windows service:** it runs as
SYSTEM, so it only ever runs the node program it was installed with, whatever `program` says (the log
says so once). There, run `blueteeth-service.exe` as a program, with the service stopped. The service notices within a few seconds; a
misspelt key stops every change until it's fixed.

```toml
[[adapter]]
program  = '/path/to/blueteeth-pc'
device   = '<the device path blueteeth-pc lists>'
data     = '/path/to/its/own/data/folder'
firmware = '/path/to/the/realtek/files'
log      = '/path/to/node.log'          # optional
```

- **The data folder** holds the adapter's pairings. It must be new or empty; the program makes it
  private to the account that creates it. Each adapter needs its own.
- The program, the firmware folder and the data folder must be usable by the service's account.
- **Realtek's firmware** comes with the installer and the packages: `rtl8761bu_fw` and
  `rtl8761bu_config`, linux-firmware's `.bin` files under the names BTstack looks for, unmodified,
  version 0x09A98A6B (commit `45dc5f0b8e2f`), the version our tests passed on. The newer 0xDFC6D922
  is reported to cause frequent reconnects with Xbox controllers.

Details: [pc-adapter-plan.md](pc-adapter-plan.md).
