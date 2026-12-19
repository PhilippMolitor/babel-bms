# trouble-host 0.7.0, patched

The crate [`trouble-host@0.7.0`](https://crates.io/crates/trouble-host/0.7.0)
(Apache-2.0 OR MIT, see `LICENSE-APACHE` and `LICENSE-MIT`), with one fix
from upstream: [embassy-rs/trouble#731](https://github.com/embassy-rs/trouble/pull/731),
"answer a connection parameter update request with its own identifier".

Without it TrouBLE answered a peripheral's L2CAP Connection Parameter Update
Request under a fresh identifier. A JK BMS asks for new parameters right
after connecting, never sees its answer, and drops the link 30 s later with
"Unacceptable Connection Parameters".

The firmware uses it through `[patch.crates-io]` in `firmware/esp32/Cargo.toml`.
The first commit adding this folder is the crate as published; the next one
is the fix. Drop the folder and the patch once a TrouBLE release that speaks
esp-radio's bt-hci has the fix (backlog `BLE-3`).

Kept out of the repository's gates (format, typos, markers) as upstream code.
