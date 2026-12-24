//! The CAN bus: what is connected to it, pins, settings and bus state.

use bms_console::{CanBus, CanLimits, CanProtocol, CanSettings, CanStatus, CanUpdate, Command};
use board_pins::{Feature, PinsUpdate};
use leptos::prelude::*;

use crate::number::{NumberField, TenthsField};
use crate::setup::{Actions, Ctx, Info, Power, RESTARTS, Slots, pin_list};
use crate::state::Ui;
use crate::view::{Tone, icon};

/// The fixed node ID suggested for a drone. ArduPilot itself is node 10, PX4
/// node 1, and what they hand out starts at 125.
const DRONE_NODE_ID: u8 = 50;

pub(crate) fn bus_state(b: CanBus) -> (Tone, &'static str, &'static str) {
    match b {
        CanBus::Off => (Tone::Muted, "Off", "BMS data isn't sent on CAN."),
        CanBus::Waiting => (
            Tone::Busy,
            "Waiting",
            "Sending starts once the BMS delivers data.",
        ),
        CanBus::NoId => (
            Tone::Busy,
            "Waiting for a node ID",
            "The autopilot has to give the board a node ID. ArduPilot does so by itself, PX4 with UAVCAN_ENABLE set to 2 or more. If yours doesn't, switch the automatic node ID off.",
        ),
        CanBus::Ok => (Tone::Good, "Sending", "The bus acknowledges every frame."),
        CanBus::NoAck => (
            Tone::Warn,
            "No acknowledgement",
            "Nobody answers: check the wiring, the 120 Ω termination and the bitrate.",
        ),
        CanBus::BusOff => (
            Tone::Bad,
            "Bus off",
            "Too many bus errors, recovering: check the wiring and the bitrate.",
        ),
    }
}

pub(crate) fn can_info(ui: Ui) -> Info {
    let on = ui.can.get().filter(|c| c.settings.enabled);
    let Some((c, pins)) = on.zip(pin_list(ui, Feature::Can)) else {
        let needs = match ui.built_in(Feature::Can) {
            Some(_) => "The transceiver is on the board.",
            None => "Needs 2 pins.",
        };
        return Info::Off(format!(
            "Sends the battery data to a VESC, a solar inverter or a drone. {needs}"
        ));
    };
    if c.id_conflict {
        return Info::On(
            Tone::Bad,
            format!("Node ID {} is taken ({pins})", c.settings.node_id),
        );
    }
    let (tone, title, _) = bus_state(c.bus);
    let node = (c.given_id.filter(|_| c.bus == CanBus::Ok))
        .map(|id| format!(" as node {id}"))
        .unwrap_or_default();
    let heard = heard(&c);
    Info::On(tone, format!("{title}{node}{heard} ({pins})"))
}

/// What answers on the bus, for the line under the page's name.
fn heard(c: &CanStatus) -> String {
    match (c.settings.protocol, c.heard) {
        (_, 0) => String::new(),
        (CanProtocol::Vesc, 1) => ", 1 VESC heard".into(),
        (CanProtocol::Vesc, n) => format!(", {n} VESCs heard"),
        (CanProtocol::Inverter, _) => ", inverter heard".into(),
        (CanProtocol::DroneCan, 1) => ", 1 device heard".into(),
        (CanProtocol::DroneCan, n) => format!(", {n} devices heard"),
    }
}

fn protocol_name(p: CanProtocol) -> &'static str {
    match p {
        CanProtocol::Vesc => "VESC",
        CanProtocol::Inverter => "Solar inverter",
        CanProtocol::DroneCan => "Drone",
    }
}

/// What still keeps an inverter from being switched on.
fn limits_missing(l: &CanLimits) -> Option<&'static str> {
    if l.charge_dv != 0 && l.discharge_dv != 0 && l.discharge_dv >= l.charge_dv {
        return Some("The lowest voltage has to be below the highest.");
    }
    (!l.is_complete()).then_some("Enter all four limits.")
}

/// A pack voltage in tenths as volts per cell, to check a limit against the
/// cells' datasheet.
fn per_cell(dv: u16, cells: usize) -> Option<String> {
    (dv > 0 && cells > 0).then(|| format!("{:.2} V per cell", f64::from(dv) / 10.0 / cells as f64))
}

/// Sends `settings` and waits until the board has them, then gives CAN
/// its pins: with them the board restarts, and CAN starts.
async fn start(
    ctx: Ctx,
    update: CanUpdate,
    has: impl Fn(CanSettings) -> bool + 'static,
) -> Result<(), String> {
    let ui = ctx.ui;
    ui.change(Command::Can(update), move |ui| {
        ui.can.get_untracked().is_some_and(|c| has(c.settings))
    })
    .await?;
    ctx.save_pins().await
}

pub(crate) fn can_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    // A transceiver on the board has its pins: nothing to choose first.
    let pins = ctx.board.built_in(Feature::Can).is_none();
    let limits = move || {
        let s = ui.can.get().map(|c| c.settings)?;
        (s.protocol == CanProtocol::Inverter && !s.limits.is_complete())
            .then_some("Enter the limits for the inverter")
    };
    Power {
        first: Signal::derive(move || pins.then_some("Choose its pins").or_else(limits)),
        on: Callback::new(move |()| {
            let update = CanUpdate {
                enabled: Some(true),
                ..CanUpdate::default()
            };
            ctx.flip(start(ctx, update, |s| s.enabled));
        }),
        off: Callback::new(move |()| ctx.flip(ui.change_pins(PinsUpdate::off(Feature::Can)))),
    }
}

#[component]
pub(crate) fn CanForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let on = Signal::derive(move || can_info(ui).is_on());
    let draft = RwSignal::new(CanSettings {
        enabled: true,
        ..CanSettings::default()
    });
    // What the board has, once it says so and whenever that changes.
    let board = Memo::new(move |_| ui.can.get().map(|c| c.settings));
    Effect::new(move || {
        if let Some(s) = board.get() {
            draft.set(CanSettings { enabled: true, ..s });
        }
    });
    let [id_ok, rate_ok, battery_ok] = [(); 3].map(|()| RwSignal::new(true));
    let edit = move |f: &dyn Fn(&mut CanSettings)| draft.update(|d| f(d));
    let save = move |()| {
        let d = draft.get_untracked();
        let update = CanUpdate {
            enabled: Some(d.enabled),
            protocol: Some(d.protocol),
            node_id: Some(d.node_id),
            kbps: Some(d.kbps),
            rate_hz: Some(d.rate_hz),
            battery: Some(d.battery),
            charge_dv: Some(d.limits.charge_dv),
            discharge_dv: Some(d.limits.discharge_dv),
            charge_da: Some(d.limits.charge_da),
            discharge_da: Some(d.limits.discharge_da),
        };
        ctx.run(start(ctx, update, move |s| s == d));
    };
    let protocol = Memo::new(move |_| draft.get().protocol);
    let auto_id = Memo::new(move |_| draft.get().has_auto_node_id());
    let limits = Memo::new(move |_| draft.get().limits);
    let missing = move || {
        (protocol.get() == CanProtocol::Inverter)
            .then(|| limits_missing(&limits.get()))
            .flatten()
    };
    let cells = Memo::new(move |_| ui.data.with(|d| d.as_ref().map_or(0, |s| s.cell_mv.len())));
    let cell_hint = move |dv: fn(&CanLimits) -> u16, usual: &'static str| {
        Signal::derive(move || {
            per_cell(limits.with(dv), cells.get()).unwrap_or_else(|| usual.into())
        })
    };
    let changed = move || ctx.pins_changed() || board.get().is_some_and(|s| s != draft.get());
    view! {
        {move || ui.can.get().filter(|_| on.get()).map(|c| {
            let (tone, _, detail) = bus_state(c.bus);
            view! {
                // The line under the page's name has the state; this is what to do about it.
                {(c.bus != CanBus::Ok).then(|| view! {
                    <p class=format!("status {}", tone.class())>{icon("info")}<span>{detail}</span></p>
                })}
                {c.id_conflict.then(|| view! {
                    <p class="status bad">{icon("alert")}<span>"Another device on the bus uses node ID " {c.settings.node_id} ". Pick a different one."</span></p>
                })}
            }
        })}
        {ctx.board.built_in(Feature::Can).is_none().then(|| view! {
            <p class="hint">"Needs a CAN transceiver, such as an SN65HVD230, on these pins."</p>
        })}
        <h3>"Connected device"</h3>
        <div class="segmented" role="group" aria-label="Connected device">
            {CanProtocol::ALL.map(|p| view! {
                <button type="button" class="segment" aria-pressed=move || (protocol.get() == p).to_string()
                    on:click=move |_| edit(&|s| {
                        if s.protocol != p {
                            s.protocol = p;
                            s.kbps = p.default_kbps();
                            s.node_id = p.default_node_id();
                            s.rate_hz = p.rates_hz().0;
                            // The fields for the old one are gone.
                            [id_ok, rate_ok, battery_ok].iter().for_each(|ok| ok.set(true));
                        }
                    })>
                    {protocol_name(p)}
                </button>
            }).collect_view()}
        </div>
        <Show when=move || protocol.get() == CanProtocol::DroneCan>
            <p class="hint segmented-hint">"The autopilot sees a DroneCAN smart battery. In ArduPilot, set BATT_MONITOR to 8. With several packs, BATT_SERIAL_NUM picks one by its battery number."</p>
        </Show>
        <Show when=move || protocol.get() == CanProtocol::Inverter>
            <p class="hint segmented-hint">"The inverter sees a Pylontech battery. Set its battery type to Pylontech or lithium over CAN."</p>
            <h3>"Limits for the inverter"</h3>
            <p class="hint">"The inverter charges and discharges your pack up to these limits. Take them from the datasheets of your cells and BMS, and use the lower one."</p>
            <div class="fields">
                <TenthsField
                    label="Highest voltage (V)"
                    hint=cell_hint(|l| l.charge_dv, "Charging stops here")
                    max=CanLimits::MAX_DV
                    value=Signal::derive(move || limits.get().charge_dv)
                    set=move |v| edit(&|s| s.limits.charge_dv = v)
                />
                <TenthsField
                    label="Lowest voltage (V)"
                    hint=cell_hint(|l| l.discharge_dv, "Discharging stops here")
                    max=CanLimits::MAX_DV
                    value=Signal::derive(move || limits.get().discharge_dv)
                    set=move |v| edit(&|s| s.limits.discharge_dv = v)
                />
                <TenthsField
                    label="Charge current (A)"
                    hint="At most".to_string()
                    max=CanLimits::MAX_DA
                    value=Signal::derive(move || limits.get().charge_da)
                    set=move |v| edit(&|s| s.limits.charge_da = v)
                />
                <TenthsField
                    label="Discharge current (A)"
                    hint="At most".to_string()
                    max=CanLimits::MAX_DA
                    value=Signal::derive(move || limits.get().discharge_da)
                    set=move |v| edit(&|s| s.limits.discharge_da = v)
                />
            </div>
            {move || missing().map(|m| view! { <p class="status">{icon("info")}<span>{m}</span></p> })}
        </Show>
        <h3>"Bus"</h3>
        <div class="fields">
            <label class="field">
                <span>"Bitrate"</span>
                <select on:change=move |ev| {
                    if let Ok(k) = event_target_value(&ev).parse::<u16>() {
                        edit(&|s| s.kbps = k);
                    }
                }>
                    {can_bus::BITRATES_KBPS.iter().map(|&k| view! {
                        <option value=k.to_string() selected=move || draft.get().kbps == k>{format!("{k} kbit/s")}</option>
                    }).collect_view()}
                </select>
                <small>{move || match protocol.get() {
                    CanProtocol::Vesc => "VESC Tool default: 500",
                    CanProtocol::Inverter => "Pylontech uses 500",
                    CanProtocol::DroneCan => "DroneCAN uses 1000",
                }}</small>
            </label>
            <Show when=move || protocol.get() == CanProtocol::DroneCan>
                <div class="field">
                    <span>"Automatic node ID"</span>
                    <label class="check">
                        <input type="checkbox" class="switch"
                            prop:checked=move || auto_id.get()
                            on:change=move |ev| {
                                let auto = event_target_checked(&ev);
                                id_ok.set(true);
                                edit(&|s| s.node_id = if auto { CanSettings::AUTO_NODE_ID } else { DRONE_NODE_ID });
                            } />
                        "The autopilot chooses"
                    </label>
                </div>
            </Show>
            {move || protocol.get().node_ids().filter(|_| !auto_id.get()).map(|(min, max)| view! {
                <NumberField
                    label="Node ID"
                    hint=format!("{min} to {max}, unique on the bus")
                    min=min
                    max=max
                    value=Signal::derive(move || draft.get().node_id)
                    set=move |id| edit(&|s| s.node_id = id)
                    valid=id_ok
                />
            })}
            <Show when=move || protocol.get() == CanProtocol::DroneCan>
                <NumberField
                    label="Battery number"
                    hint="0 for the first pack. Give each pack its own.".to_string()
                    min=0
                    max=255
                    value=Signal::derive(move || draft.get().battery)
                    set=move |n| edit(&|s| s.battery = n)
                    valid=battery_ok
                />
            </Show>
            {move || {
                let p = protocol.get();
                let max = p.rates_hz().1;
                (p != CanProtocol::Inverter).then(|| view! {
                    <NumberField
                        label="Updates per second"
                        hint=match p {
                            CanProtocol::DroneCan => format!("1 to {max}. The BMS is read about once a second, so more only repeats values."),
                            _ => format!("1 to {max}"),
                        }
                        min=1
                        max=max
                        value=Signal::derive(move || draft.get().rate_hz)
                        set=move |hz| edit(&|s| s.rate_hz = hz)
                        valid=rate_ok
                    />
                })
            }}
        </div>
        // Last: suggested pins are filled in, and rarely change.
        <Slots ctx=ctx />
        <Actions
            ctx=ctx
            on=on
            changed=Signal::derive(changed)
            ready=Signal::derive(move || ctx.pins_ready() && match protocol.get() {
                CanProtocol::Vesc => id_ok.get() && rate_ok.get(),
                CanProtocol::Inverter => missing().is_none(),
                CanProtocol::DroneCan => id_ok.get() && rate_ok.get() && battery_ok.get(),
            })
            save=save
            note=Signal::derive(move || if ctx.pins_changed() || !on.get() { RESTARTS } else { "" })
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_which_limits_are_missing() {
        let l = CanLimits {
            charge_dv: 560,
            discharge_dv: 480,
            charge_da: 500,
            discharge_da: 1000,
        };
        assert_eq!(limits_missing(&l), None);
        let none = limits_missing(&CanLimits::default());
        assert_eq!(none, Some("Enter all four limits."));
        let swapped = CanLimits {
            charge_dv: 480,
            discharge_dv: 560,
            ..l
        };
        assert!(limits_missing(&swapped).is_some_and(|m| m.contains("below")));
    }

    #[test]
    fn shows_a_limit_per_cell() {
        assert_eq!(per_cell(560, 16).as_deref(), Some("3.50 V per cell"));
        assert_eq!(per_cell(0, 16), None);
        assert_eq!(per_cell(560, 0), None);
    }
}
