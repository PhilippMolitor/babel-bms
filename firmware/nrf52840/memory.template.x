/* Layout for nRF52840 boards that ship the Adafruit nRF52 UF2 bootloader
 * with SoftDevice S140 v6.1.1 (nice!nano, "SuperMini", most AliExpress
 * clones). The MBR + SoftDevice occupy 0x00000..0x26000 and the bootloader
 * starts at 0xF4000. We do not enable the SoftDevice (Bluetooth uses Nordic's
 * SoftDevice Controller linked into the app), so all RAM except the 8 bytes
 * the MBR uses for interrupt forwarding is ours.
 *
 * The page 0xF3000..0xF4000 holds the paired BMS (src/storage.rs), so the
 * application ends there.
 *
 * build.rs copies this file to memory.x. If your bootloader reports S140 v7.x
 * (see INFO_UF2.TXT on the UF2 drive), build with `cargo xtask uf2 --target
 * nrf52840-s140v7` (sets BMS_HID_APP_ORIGIN=0x27000, LENGTH follows).
 * Flashing over SWD without a bootloader: ORIGIN = 0x0, LENGTH = 0xF3000,
 * RAM ORIGIN = 0x20000000, LENGTH = 256K. */
MEMORY
{
  FLASH : ORIGIN = 0x00026000, LENGTH = 0xCD000
  RAM   : ORIGIN = 0x20000008, LENGTH = 0x3FFF8
}
