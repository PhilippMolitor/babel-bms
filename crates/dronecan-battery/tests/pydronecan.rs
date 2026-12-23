//! Checks our frames against pydronecan 1.0.27, the DroneCAN project's own
//! encoder: the constants are its output for the same values. And no state or
//! frame may cause a panic.

use bms_core::{BatteryState, DeciCelsius, Faults};
use can_bus::Frame;
use dronecan_battery::{MAX_FRAMES, Node, device, source};

const MAC: [u8; 6] = [1, 2, 3, 4, 5, 6];
const UPTIME_S: u32 = 3725;

const NODE_STATUS: &[(u32, &[u8])] = &[(
    0x1801552A,
    &[0x8D, 0x0E, 0x00, 0x00, 0x40, 0x00, 0x00, 0xC0],
)];

const BATTERY_INFO_AUX: &[(u32, &[u8])] = &[
    (
        0x184E242A,
        &[0x04, 0x19, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80],
    ),
    (
        0x184E242A,
        &[0x00, 0x00, 0x04, 0x73, 0x43, 0x76, 0x43, 0x20],
    ),
    (
        0x184E242A,
        &[0x70, 0x43, 0x74, 0x43, 0x75, 0x00, 0x00, 0x00],
    ),
    (
        0x184E242A,
        &[0x00, 0xFF, 0x7F, 0x73, 0x4B, 0x00, 0x00, 0x60],
    ),
];

const BATTERY_INFO: &[(u32, &[u8])] = &[
    (
        0x1804442A,
        &[0xEB, 0x4F, 0xA3, 0x5C, 0x73, 0x4B, 0x26, 0x80],
    ),
    (
        0x1804442A,
        &[0x4A, 0xFF, 0x7F, 0xA8, 0x58, 0xA8, 0x5C, 0x20],
    ),
    (
        0x1804442A,
        &[0x00, 0x00, 0x09, 0x18, 0x99, 0x05, 0x00, 0x00],
    ),
    (
        0x1804442A,
        &[0x00, 0x00, 0x00, 0x00, 0x42, 0x61, 0x62, 0x20],
    ),
    (0x1804442A, &[0x65, 0x6C, 0x42, 0x4D, 0x53, 0x40]),
];

/// To node 10, with a unique ID of 1 to 6 and then zeros.
const NODE_INFO: &[(u32, &[u8])] = &[
    (
        0x1E010AAA,
        &[0xB1, 0x9A, 0x8D, 0x0E, 0x00, 0x00, 0x40, 0x89],
    ),
    (
        0x1E010AAA,
        &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x29],
    ),
    (
        0x1E010AAA,
        &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09],
    ),
    (
        0x1E010AAA,
        &[0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x29],
    ),
    (
        0x1E010AAA,
        &[0x03, 0x04, 0x05, 0x06, 0x00, 0x00, 0x00, 0x09],
    ),
    (
        0x1E010AAA,
        &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x29],
    ),
    (
        0x1E010AAA,
        &[0x00, 0x64, 0x65, 0x76, 0x2E, 0x6D, 0x6F, 0x09],
    ),
    (
        0x1E010AAA,
        &[0x6C, 0x69, 0x74, 0x6F, 0x72, 0x2E, 0x62, 0x29],
    ),
    (
        0x1E010AAA,
        &[0x61, 0x62, 0x65, 0x6C, 0x2D, 0x62, 0x6D, 0x09],
    ),
    (0x1E010AAA, &[0x73, 0x69]),
];

fn frames(expected: &[(u32, &[u8])]) -> Vec<Frame> {
    let frame = |&(id, data): &(u32, &[u8])| Frame::extended(id, data);
    expected.iter().map(frame).collect()
}

/// Four cells at 14.9 V, half full, drawing 12.3 A, too hot.
fn pack() -> BatteryState {
    BatteryState {
        voltage_mv: 14_900,
        current_ma: -12_300,
        remaining_mah: 10_000,
        full_charge_mah: 20_000,
        design_mah: 20_000,
        soc_percent: 50,
        soh_percent: Some(98),
        cycle_count: 117,
        cell_mv: [3725, 3731, 3718, 3726].into_iter().collect(),
        temperatures: [DeciCelsius(235), DeciCelsius(210)].into_iter().collect(),
        faults: Faults {
            discharge_overtemp: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn sends_what_pydronecan_would() {
    let round = Node::new(42, MAC).round(Some(&pack()), UPTIME_S);
    let expected = [NODE_STATUS, BATTERY_INFO_AUX, BATTERY_INFO].concat();
    assert_eq!(round.as_slice(), frames(&expected));
}

#[test]
fn says_who_it_is() {
    let mut node = Node::new(42, MAC);
    node.round(Some(&pack()), UPTIME_S);
    // GetNodeInfo from node 10 to 42, transfer 9, as pydronecan numbers it.
    let request = Frame::extended(0x1E01_AA8A, &[0xC9]);
    assert_eq!(node.reply(&request, UPTIME_S).as_slice(), frames(NODE_INFO));
    for other in [
        // To node 43, for another service, a response, not a request frame.
        Frame::extended(0x1E01_AB8A, &[0xC9]),
        Frame::extended(0x1E02_AA8A, &[0xC9]),
        Frame::extended(0x1E01_2A8A, &[0xC9]),
        Frame::extended(0x1E01_AA8A, &[0x89]),
        Frame::extended(0x1E01_AA8A, &[]),
        Frame::standard(0x28A, &[0xC9]),
    ] {
        assert!(node.reply(&other, UPTIME_S).is_empty(), "{other:?}");
    }
}

#[test]
fn stale_data_leaves_only_a_warning() {
    let mut node = Node::new(42, MAC);
    let health = |round: &[Frame]| round[0].data()[4] >> 6;
    let mut healthy = pack();
    healthy.faults = Faults::default();
    assert_eq!(health(&node.round(Some(&healthy), 1)), 0);
    let stale = node.round(None, 2);
    assert_eq!((stale.len(), health(&stale)), (1, 1));
    assert_eq!(device(&stale[0]), Some(42));
}

#[test]
fn each_round_has_a_new_transfer_id() {
    let mut node = Node::new(42, MAC);
    let ids: Vec<u8> = (0..33)
        .map(|s| node.round(None, s)[0].data()[7] & 0x1F)
        .collect();
    assert!(
        ids.iter()
            .enumerate()
            .all(|(i, &id)| usize::from(id) == i % 32)
    );
}

#[test]
fn unknown_stays_unknown() {
    // No capacity, temperature or cells yet.
    let state = BatteryState {
        voltage_mv: 14_900,
        ..Default::default()
    };
    let round = Node::new(42, MAC).round(Some(&state), 0);
    // Without the cells: status and BatteryInfo.
    assert_eq!(round.len(), 1 + BATTERY_INFO.len());
    let payload: Vec<u8> = round[1..]
        .iter()
        .flat_map(|f| f.data().split_last().unwrap().1.to_vec())
        .skip(2)
        .collect();
    let nan = [0xFF, 0x7F];
    // Temperature, energy left and energy when full.
    for at in [0, 8, 10] {
        assert_eq!(payload[at..at + 2], nan, "{at}");
    }
}

#[test]
fn finds_the_sender() {
    let f = |id| Frame::extended(id, &[0xC0]);
    assert_eq!(source(&f(0x1801_552A)), Some(42));
    assert_eq!(device(&f(0x1801_552A)), Some(42));
    // A battery, and a service that has the status's number in its ID.
    assert_eq!(device(&f(0x1804_442A)), None);
    assert_eq!(device(&f(0x1801_55AA)), None);
    // Anonymous, and not DroneCAN.
    assert_eq!(source(&f(0x1800_0100)), None);
    assert_eq!(source(&Frame::standard(0x42A, &[])), None);
}

#[test]
fn any_state_makes_its_frames() {
    let mut node = Node::new(125, MAC);
    let mut longest = 0;
    for state in bms_core::garbage::states() {
        let round = node.round(Some(&state), u32::MAX);
        longest = longest.max(round.len());
        // Both transfers are complete: the last frame of each ends one.
        let ends = round
            .iter()
            .filter(|f| f.data().last().unwrap() & 0x40 != 0);
        assert_eq!(ends.count(), 2 + usize::from(!state.cell_mv.is_empty()));
    }
    assert_eq!(longest, MAX_FRAMES);
}

#[test]
fn garbage_never_panics() {
    let node = Node::new(42, MAC);
    let request = [0x1E, 0x01, 0xAA, 0x8A, 0xC9];
    checked_bytes::garbage::feed(&[&request], |input| {
        let (id, data) = input.split_first_chunk().unwrap_or((&[0; 4], input));
        for frame in [
            Frame::extended(u32::from_be_bytes(*id), data),
            Frame::standard(u16::from_be_bytes([id[0], id[1]]), data),
        ] {
            let _ = node.reply(&frame, 0);
            let _ = device(&frame);
        }
    });
}
