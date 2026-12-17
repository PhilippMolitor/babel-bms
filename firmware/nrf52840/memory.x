/* Layout for nRF52840 boards that ship the Adafruit nRF52 UF2 bootloader
 * with SoftDevice S140 v6.1.1 (nice!nano, "SuperMini", most AliExpress
 * clones). The MBR + SoftDevice occupy 0x00000..0x26000 and the bootloader
 * starts at 0xF4000. We do not enable the SoftDevice, so all RAM except the
 * 8 bytes the MBR uses for interrupt forwarding is ours.
 *
 * If your bootloader reports S140 v7.x (see INFO_UF2.TXT on the UF2 drive),
 * use ORIGIN = 0x27000, LENGTH = 0xCD000 instead.
 * Flashing over SWD without a bootloader: ORIGIN = 0x0, LENGTH = 1024K,
 * RAM ORIGIN = 0x20000000, LENGTH = 256K. */
MEMORY
{
  FLASH : ORIGIN = 0x00026000, LENGTH = 0xCE000
  RAM   : ORIGIN = 0x20000008, LENGTH = 0x3FFF8
}
