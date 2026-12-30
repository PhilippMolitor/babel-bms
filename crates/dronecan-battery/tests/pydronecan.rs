//! Checks our frames against pydronecan 1.0.27, the DroneCAN project's own
//! encoder: the constants are its output for the same values. And no state or
//! frame may cause a panic.

use bms_core::{BatteryState, DeciCelsius, Faults};
use can_bus::{Frame, Id};
use dronecan_battery::{Config, MAX_FRAMES, Node, device, source};

const MAC: [u8; 6] = [1, 2, 3, 4, 5, 6];
const NOW_MS: u64 = 3_725_000;
const SECOND: u64 = 1000;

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

/// The bytes of both battery messages that differ between battery 0 and 165.
const NUMBERED: [(u8, u8); 7] = [
    (0x04, 0x51),
    (0x19, 0xE0),
    (0x00, 0x52),
    (0x00, 0x80),
    (0xEB, 0xED),
    (0x4F, 0x97),
    (0x00, 0xA5),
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

const FIXED: Config = Config {
    node_id: Some(42),
    battery: 0,
    rate_hz: 1,
};

fn node(config: Config) -> Node {
    Node::new(config, MAC, 1, 0)
}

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
    let round = node(FIXED).poll(Some(&pack()), NOW_MS);
    let expected = [NODE_STATUS, BATTERY_INFO_AUX, BATTERY_INFO].concat();
    assert_eq!(round.as_slice(), frames(&expected));
}

#[test]
fn sends_the_average_power_once_known() {
    let average = |power_10s_mw| {
        let mut state = pack();
        state.averages.power_10s_mw = power_10s_mw;
        let round = node(FIXED).poll(Some(&state), NOW_MS);
        // The checksum, temperature, voltage and current come first.
        let info = &round[round.len() - BATTERY_INFO.len()..];
        let bytes: Vec<u8> = info
            .iter()
            .flat_map(|f| f.data().split_last().unwrap().1.to_vec())
            .collect();
        [bytes[8], bytes[9]]
    };
    // Half floats: 128 W drawn is positive, as the current is.
    assert_eq!(average(Some(-128_000)), 0x5800u16.to_le_bytes());
    assert_eq!(average(Some(128_000)), 0xD800u16.to_le_bytes());
    assert_eq!(average(None), [0xFF, 0x7F]);
}

#[test]
fn says_who_it_is() {
    let mut node = node(FIXED);
    node.poll(Some(&pack()), NOW_MS);
    // GetNodeInfo from node 10 to 42, transfer 9, as pydronecan numbers it.
    let request = Frame::extended(0x1E01_AA8A, &[0xC9]);
    assert_eq!(
        node.receive(&request, NOW_MS).reply.as_slice(),
        frames(NODE_INFO)
    );
    for other in [
        // To node 43, for another service, a response, not a request frame.
        Frame::extended(0x1E01_AB8A, &[0xC9]),
        Frame::extended(0x1E02_AA8A, &[0xC9]),
        Frame::extended(0x1E01_2A8A, &[0xC9]),
        Frame::extended(0x1E01_AA8A, &[0x89]),
        Frame::extended(0x1E01_AA8A, &[]),
        Frame::standard(0x28A, &[0xC9]),
    ] {
        assert!(node.receive(&other, NOW_MS).reply.is_empty(), "{other:?}");
    }
}

#[test]
fn stale_data_leaves_only_a_warning() {
    let mut node = node(FIXED);
    let health = |round: &[Frame]| round[0].data()[4] >> 6;
    let mut healthy = pack();
    healthy.faults = Faults::default();
    assert_eq!(health(&node.poll(Some(&healthy), SECOND)), 0);
    let stale = node.poll(None, 2 * SECOND);
    assert_eq!((stale.len(), health(&stale)), (1, 1));
    assert_eq!(device(&stale[0]), Some(42));
}

#[test]
fn each_round_has_a_new_transfer_id() {
    let mut node = node(FIXED);
    let ids: Vec<u8> = (0..33)
        .map(|s| node.poll(None, s * SECOND)[0].data()[7] & 0x1F)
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
    let round = node(FIXED).poll(Some(&state), 0);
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
    let mut node = node(FIXED);
    let mut longest = 0;
    for (state, second) in bms_core::garbage::states().zip(1..) {
        let round = node.poll(Some(&state), second * SECOND);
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
fn numbers_the_battery() {
    let config = Config {
        battery: 0xA5,
        ..FIXED
    };
    let of = |config| -> Vec<u8> {
        let round = node(config).poll(Some(&pack()), 0);
        round.iter().flat_map(|f| f.data().to_vec()).collect()
    };
    // pydronecan's frames for battery 165: only the number and the checksum
    // of each transfer differ.
    let changed: Vec<(u8, u8)> = (of(FIXED).into_iter().zip(of(config)))
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed, NUMBERED);
}

#[test]
fn a_faster_rate_repeats_only_the_battery() {
    let mut node = node(Config {
        rate_hz: 3,
        ..FIXED
    });
    let (mut statuses, mut batteries) = (Vec::new(), 0);
    while node.due_ms() < 10 * SECOND {
        let now = node.due_ms();
        let round = node.poll(Some(&pack()), now);
        if round.iter().any(|f| device(f).is_some()) {
            statuses.push(now);
        }
        batteries += round.iter().filter(|f| f.id == INFO && ends(f)).count();
        // Not due again yet.
        assert!(node.poll(Some(&pack()), now).is_empty());
    }
    assert!((30..=31).contains(&batteries), "{batteries}");
    assert!(statuses.windows(2).all(|w| w[1] - w[0] <= SECOND));
}

const INFO: Id = Id::Extended(0x1804_442A);

fn ends(f: &Frame) -> bool {
    f.data().last().is_some_and(|tail| tail & 0x40 != 0)
}

const AUTO: Config = Config {
    node_id: None,
    ..FIXED
};

/// What an allocator at node 10 says: it has the first 6 bytes of the unique
/// ID, 12, all 16 and gives node 125.
const ANSWERS: [&[(u32, &[u8])]; 3] = [
    &[(
        0x1E00_010A,
        &[0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0xC3],
    )],
    &[
        (
            0x1E00_010A,
            &[0xAF, 0xC8, 0x00, 0x01, 0x02, 0x03, 0x04, 0x84],
        ),
        (
            0x1E00_010A,
            &[0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24],
        ),
        (0x1E00_010A, &[0x00, 0x44]),
    ],
    &[
        (
            0x1E00_010A,
            &[0x11, 0xAB, 0xFA, 0x01, 0x02, 0x03, 0x04, 0x85],
        ),
        (
            0x1E00_010A,
            &[0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x25],
        ),
        (0x1E00_010A, &[0x00, 0x00, 0x00, 0x00, 0x00, 0x45]),
    ],
];

/// The requests, without the random part of their IDs.
const REQUESTS: [&[u8]; 3] = [
    &[0x01, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0xC0],
    &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC1],
    &[0x00, 0x00, 0x00, 0x00, 0x00, 0xC2],
];

fn request(node: &mut Node) -> (u64, Frame) {
    let now = node.due_ms();
    let sent = node.poll(Some(&pack()), now);
    let &[frame] = sent.as_slice() else {
        panic!("{sent:?}")
    };
    let Id::Extended(id) = frame.id else {
        panic!("{sent:?}")
    };
    // Low priority, data type 1 in two bits, a message, anonymous.
    assert_eq!(id & 0x1F00_03FF, 0x1800_0100);
    (now, frame)
}

/// The answers to its requests; the time of the last.
fn allocate(node: &mut Node) -> u64 {
    let mut answered = 0;
    for (expected, answer) in REQUESTS.iter().zip(ANSWERS) {
        assert_eq!(node.node_id(), None);
        let (now, sent) = request(node);
        assert_eq!(sent.data(), *expected);
        // The first after a random pause, the others before the allocator
        // gives up.
        let wait = now - answered;
        assert!(if answered == 0 {
            wait <= 1000
        } else {
            wait <= 400
        });
        for f in frames(answer) {
            node.receive(&f, now);
        }
        answered = now;
    }
    answered
}

#[test]
fn gets_a_node_id_from_the_autopilot() {
    let mut node = node(AUTO);
    let now = allocate(&mut node);
    assert_eq!(node.node_id(), Some(125));
    // Then it is a battery like any other, at once.
    assert_eq!(node.due_ms(), now);
    let round = node.poll(Some(&pack()), now);
    assert_eq!(device(&round[0]), Some(125));
    assert_eq!(round.len(), 10);
}

#[test]
fn asks_again_when_nobody_answers() {
    let mut node = node(AUTO);
    let mut last = 0;
    let mut waits = std::collections::BTreeSet::new();
    for i in 0..40 {
        let (now, sent) = request(&mut node);
        assert_eq!(sent.data()[..7], REQUESTS[0][..7]);
        assert_eq!(sent.data()[7], 0xC0 | (i % 32));
        assert!((600..=1000).contains(&(now - last)), "{}", now - last);
        waits.insert(now - last);
        last = now;
    }
    assert!(waits.len() > 20, "{waits:?}");
}

#[test]
fn waits_while_another_node_asks() {
    let mut node = node(AUTO);
    let (now, _) = request(&mut node);
    for f in frames(ANSWERS[0]) {
        node.receive(&f, now);
    }
    assert!(node.due_ms() <= now + 400);
    // Somebody else's request, and an answer to it.
    let other = [
        Frame::extended(0x1812_3500, &[1, 9, 9, 9, 9, 9, 9, 0xC0]),
        Frame::extended(0x1E00_010A, &[0, 9, 9, 9, 9, 9, 9, 0xC4]),
    ];
    for f in other {
        node.receive(&f, now);
        assert!(node.due_ms() >= now + 600);
    }
    // From the start again, not the second part.
    assert_eq!(request(&mut node).1.data()[..7], REQUESTS[0][..7]);
}

#[test]
fn a_broken_answer_gives_no_node_id() {
    let whole = frames(ANSWERS[2]);
    let mut damaged = whole.clone();
    damaged[0] = Frame::extended(0x1E00_010A, &[0x11, 0xAB, 0xF8, 1, 2, 3, 4, 0x85]);
    let mut mixed = whole.clone();
    mixed[1] = Frame::extended(0x1E00_010B, mixed[1].data());
    for bad in [&damaged[..], &mixed, &whole[1..], &whole[..2]] {
        let mut node = node(AUTO);
        for f in bad {
            node.receive(f, 0);
        }
        assert_eq!(node.node_id(), None);
    }
    // The same without the damage.
    let mut node = node(AUTO);
    for f in whole {
        node.receive(&f, 0);
    }
    assert_eq!(node.node_id(), Some(125));
}

#[test]
fn a_taken_node_id() {
    let taken = |node: u8| Frame::extended(0x1801_5500 | u32::from(node), &[0xC0]);
    let mut fixed = node(FIXED);
    assert!(!fixed.receive(&taken(41), 0).conflict);
    assert!(fixed.receive(&taken(42), 0).conflict);
    assert_eq!(fixed.node_id(), Some(42));
    // One from the autopilot is replaced.
    let mut auto = node(AUTO);
    let now = allocate(&mut auto);
    assert!(!auto.receive(&taken(125), now).conflict);
    assert_eq!(auto.node_id(), None);
    assert!(auto.due_ms() >= now + 600);
}

#[test]
fn garbage_never_panics() {
    let request = [0x1E, 0x01, 0xAA, 0x8A, 0xC9];
    let answer = [0x1E, 0x00, 0x01, 0x0A, 0x00, 1, 2, 3, 4, 5, 6, 0xC3];
    let mut nodes = [node(FIXED), node(AUTO)];
    let mut now = 0;
    checked_bytes::garbage::feed(&[&request, &answer], |input| {
        let (id, data) = input.split_first_chunk().unwrap_or((&[0; 4], input));
        for frame in [
            Frame::extended(u32::from_be_bytes(*id), data),
            // An allocator's, whatever else it says.
            Frame::extended(0x1E00_010A, data),
            Frame::standard(u16::from_be_bytes([id[0], id[1]]), data),
        ] {
            for node in &mut nodes {
                let _ = node.receive(&frame, now);
                let _ = node.poll(None, now);
                assert!(node.node_id().is_none_or(|id| (1..=125).contains(&id)));
            }
            let _ = device(&frame);
            now += 50;
        }
    });
}
