Captured JK BMS BLE frames, taken from the test suite of
[aiobmsble](https://github.com/patman15/aiobmsble) (Apache-2.0,
`tests/bms/test_jikong_bms.py`). Expected values in `tests/frames.rs` come
from the same file. The settings frame is the JK02_24S example in
`decode_jk02_settings_` of
[esphome-jk-bms](https://github.com/syssi/esphome-jk-bms) (Apache-2.0,
`components/jk_bms_ble/jk_bms_ble.cpp`).

| File | Device | Firmware |
|---|---|---|
| `jk02_24s_*` | JK-B2A20S20P, hw 10.XG | 10.08 |
| `jk02_32s_*` | JK_B2A8S20P, hw 11.XA | 11.48 |
| `jk02_32s_v15_*` | JK_PB2A16S20P, hw 15A | 15.38 |
| `jk02_32s_v19_27_*` | JK-PB2A16S20P, hw 19A | 19.27 |
| `jk02_32s_v19_05_dev_with_ready.bin` | JK_PB2A16S20P, hw 19A | 19.05 (device info followed by a "ready" command frame and `AT\r\n`) |
| `jk02_24s_ack_with_at.bin` | command acknowledgement followed by `AT\r\n` | |
| `jk02_24s_settings.bin` | settings frame (`0x01`), balancer switch on | 10.x |
