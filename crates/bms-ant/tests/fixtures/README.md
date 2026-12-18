Captured ANT BMS BLE answers, taken from the test suite of
[aiobmsble](https://github.com/patman15/aiobmsble) (Apache-2.0,
`tests/bms/test_ant_bms.py`). Expected values in `tests/frames.rs` come
from the same file.

| File | Request | Device |
|---|---|---|
| `status.bin` | status (`0x01`) | 22S pack, 4 NTCs, 80 Ah |
| `device_info.bin` | device info (`0x02`), with an extra section | hw `24BH`, sw `24BHUB00-211026A` |
