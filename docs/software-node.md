# A PC's own Bluetooth adapter as a node (the software node)

A spare USB Bluetooth adapter on a PC that runs Blueteeth can be a node too, with no Pico. A small
program, the **software node** (`blueteeth-pc`), runs the adapter, and the service starts it like
any other node. Windows keeps its own Bluetooth on the PC's other adapter.

**Tested and working** with this Realtek RTL8761BU adapter, USB ID `2C0A:8761`:
[amazon.com/dp/B0F1G6XT38](https://www.amazon.com/dp/B0F1G6XT38). Listings can change the chip
inside, so check the USB ID when it arrives. It pairs and reconnects Xbox controllers (Bluetooth
LE) and Switch Pro controllers (Classic), at about 67 reports a second. It's set up by hand, not
from the window, one adapter per PC.

Update the controller's own firmware first. Before an update, the Xbox controller tested advertised
too briefly to reconnect reliably through this adapter.

**Windows**

1. If you use Bluetooth on this PC, keep it on the PC's other adapter. Windows can't use the one
   you give to Blueteeth.
2. Switch the adapter to the WinUSB driver: run [Zadig](https://zadig.akeo.ie), pick
   **Options → List All Devices**, choose the device whose USB ID reads `2C0A 8761` or `14B0 047A` (check it:
   changing the wrong device can stop it working), choose **WinUSB** and **Replace Driver**.
3. The software node and Realtek's firmware for the adapter come with the installer, in the
   `software-node` folder where Blueteeth is installed: `blueteeth-pc.exe`, `rtl8761bu_fw` and
   `rtl8761bu_config` (linux-firmware's `.bin` files under the names BTstack looks for; firmware version 0x09A98A6B, unmodified from linux-firmware commit
   `45dc5f0b8e2f`, the version our tests passed on). The software node is for personal,
   non-commercial use only (see Licence). The newer 0xDFC6D922 is reported to cause frequent
   reconnects with Xbox controllers and hasn't been tested since the controller's update.
4. Building it yourself instead: from `firmware/pc` with the Visual Studio build tools and BTstack
   at the Pico SDK 2.2.0 commit, with `-DBLUETEETH_PC_TUNNEL=ON`; the commands are in
   `firmware/pc/README.md`. Run `blueteeth-pc` with no options: it lists the adapters it can use,
   with each one's device path.
5. Add the adapter to `adapters.toml`, beside the service's `config.toml`, and restart the
   service. The file is read only when the service starts, and a misspelt key stops every adapter
   from starting.

   ```toml
   [[adapter]]
   program  = 'C:\path\to\blueteeth-pc.exe'
   device   = '<the device path it listed>'
   data     = 'C:\path\to\its\own\data\folder'
   firmware = 'C:\path\to\the\realtek\files'
   log      = 'C:\path\to\node.log'          # optional
   ```

   - **The data folder** holds the adapter's pairings. It must be new or empty; the program makes
     it private to the account that creates it. Each adapter needs its own.
   - **When Blueteeth runs as the Windows service**, the program, the firmware folder and the data
     folder must be usable by the service's account.

   It then appears on the Nodes page like a node on USB, takes the shared address, and pairs and
   plays like any other node.

To give the adapter back to Windows: in Device Manager, find it under **Universal Serial Bus
devices**, **Uninstall device** with "remove the driver" ticked, then **Action → Scan for hardware
changes**.

**Linux:** not yet. The software node is built for Windows only for now. On Linux the adapter
still works as an ordinary Bluetooth adapter, with the kernel's `btusb` driver and the
`rtl8761bu` files from linux-firmware (most distributions install them already).

**Also accepted:** USB ID `14B0:047A`, an unbranded "Generic Bluetooth Adapter" with an RTL8761B
inside. With the same Realtek firmware it starts, scans and restarts cleanly (2026-12-23). Pairing a
controller through it hasn't been tested yet.

**Other adapters.** Only those two USB IDs are accepted; any other adapter needs its USB ID added
and a test first. Our best guess at what will work: other RTL8761B-family adapters (RTL8761BU,
RTL8761BUV), sold as "Bluetooth 5.0" or "5.1" USB adapters, such as the TP-Link UB500, because
they use the same chip and firmware. Newer RTL8761CU adapters ("Bluetooth 5.3") need different
firmware and are untested. Adapters with Broadcom, CSR, Intel or other chips aren't supported.

Details: [pc-adapter-plan.md](pc-adapter-plan.md).
