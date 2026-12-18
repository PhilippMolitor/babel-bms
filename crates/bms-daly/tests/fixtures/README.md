Captured Daly BMS BLE answers, taken from the test suite of
[aiobmsble](https://github.com/patman15/aiobmsble) (Apache-2.0,
`tests/bms/test_daly_bms.py`). Expected values in `tests/frames.rs` come
from the same file.

| File | Request | Device |
|---|---|---|
| `d2_status.bin` | D2, 62 registers from `0x0000` | 4S pack, hw `H2.0_103R_309F9F`, sw `T00K_321042_11` |
| `d2_version.bin` | D2, 32 registers from `0x00A9` | same |
| `p81_cells.bin` | 0x81, 64 registers from `0x0000` | 4S pack, hw `DL_HKMS_3.2.E` |
| `p81_status.bin` | 0x81, 62 registers from `0x0041` | same |
| `p81_version.bin` | 0x81, 74 registers from `0x0178` | same |
