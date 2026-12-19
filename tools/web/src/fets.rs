//! Switches for the BMS's charge and discharge FETs and its balancer (`FET`
//! command), shown with the live data when the board says the BMS takes
//! them. The balancer switch shows only when the BMS reports it (`bal=` in
//! `DATA`).

use core::sync::atomic::{AtomicU32, Ordering};

use bms_console::Command;
use bms_core::{BatteryState, FetUpdate};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::send;
use crate::state::Ui;
use crate::view::icon;

/// How long the BMS gets to show a switch in its data before the page says
/// it didn't take.
const SETTLE_MS: u32 = 8000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fet {
    Charge,
    Discharge,
    /// The balancer switch, not a FET, but sent and tracked the same way.
    Balancer,
}

impl Fet {
    pub(crate) fn is_on(self, s: &BatteryState) -> bool {
        match self {
            Fet::Charge => s.charge_fet_on,
            Fet::Discharge => s.discharge_fet_on,
            Fet::Balancer => s.balancer_enabled.unwrap_or(false),
        }
    }

    fn update(self, on: bool) -> FetUpdate {
        let mut u = FetUpdate::default();
        *match self {
            Fet::Charge => &mut u.charge,
            Fet::Discharge => &mut u.discharge,
            Fet::Balancer => &mut u.balancer,
        } = Some(on);
        u
    }

    fn noun(self) -> &'static str {
        match self {
            Fet::Charge => "charging",
            Fet::Discharge => "discharging",
            Fet::Balancer => "balancing",
        }
    }
}

/// Where a switch request stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    None,
    /// Discharging off waits for a second click: it can cut the computer's power.
    Confirm,
    /// Sent, waiting for the BMS's data to show it. `id` tells requests apart.
    Pending {
        fet: Fet,
        on: bool,
        id: u32,
    },
    /// The BMS's data didn't change in time.
    Failed(String),
}

impl Request {
    /// What a switch shows: the requested state while it is on its way,
    /// else the BMS's (also while discharging off waits for confirmation).
    pub(crate) fn shown(&self, fet: Fet, s: &BatteryState) -> bool {
        match self {
            Request::Pending { fet: f, on, .. } if *f == fet => *on,
            _ => fet.is_on(s),
        }
    }

    /// The request after new data: done once the data shows it.
    pub(crate) fn on_data(&self, s: &BatteryState) -> Self {
        match self {
            Request::Pending { fet, on, .. } if fet.is_on(s) == *on => Request::None,
            r => r.clone(),
        }
    }
}

/// Numbers requests, so a timer only gives up on its own.
static NEXT_ID: AtomicU32 = AtomicU32::new(0);

/// Sends a request and gives up on it after [`SETTLE_MS`].
fn switch(req: RwSignal<Request>, fet: Fet, on: bool) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    req.set(Request::Pending { fet, on, id });
    send(Command::Fet(fet.update(on)));
    spawn_local(async move {
        TimeoutFuture::new(SETTLE_MS).await;
        if matches!(req.get_untracked(), Request::Pending { id: i, .. } if i == id) {
            req.set(Request::Failed(match fet {
                Fet::Balancer => format!(
                    "The BMS still reports balancing as {}. It may have ignored the request.",
                    if on { "off" } else { "on" }
                ),
                _ => format!(
                    "The BMS still reports {} as {}. A protection may hold it off, or the BMS ignored the request.",
                    fet.noun(),
                    if on { "blocked" } else { "allowed" }
                ),
            }));
        }
    });
}

/// Keeps `req` in step with the BMS's data. Call once per page.
pub(crate) fn track(ui: Ui, req: RwSignal<Request>) {
    Effect::new(move || {
        if let Some(s) = ui.data.get() {
            let next = req.get_untracked().on_data(&s);
            if next != req.get_untracked() {
                req.set(next);
            }
        }
    });
}

/// The switches and what they're doing.
pub(crate) fn controls(s: &BatteryState, req: RwSignal<Request>) -> impl IntoView + use<> {
    let r = req.get();
    let busy = matches!(r, Request::Pending { .. } | Request::Confirm);
    let row = |fet: Fet, label: &'static str, hint: &'static str| {
        let on = r.shown(fet, s);
        view! {
            <label class="fet">
                <input
                    type="checkbox"
                    class="switch"
                    prop:checked=on
                    disabled=busy
                    on:change=move |ev| {
                        let on = event_target_checked(&ev);
                        if fet == Fet::Discharge && !on {
                            req.set(Request::Confirm);
                        } else {
                            switch(req, fet, on);
                        }
                    }
                />
                <span>
                    <b>{label}</b>
                    <small>{match (fet, fet.is_on(s)) {
                        (Fet::Balancer, true) => "On",
                        (Fet::Balancer, false) => "Off",
                        (_, true) => "Allowed",
                        (_, false) => "Blocked",
                    }} " · " {hint}</small>
                </span>
            </label>
        }
    };
    view! {
        <div class="fets">
            {row(Fet::Charge, "Charging", "off: chargers can't fill the pack")}
            {row(Fet::Discharge, "Discharging", "off: the pack powers nothing")}
            {s.balancer_enabled.is_some().then(|| {
                row(Fet::Balancer, "Balancing", "off: cells drift apart over time")
            })}
        </div>
        {match r {
            Request::Confirm => view! {
                <div class="alert bad" role="alertdialog" aria-label="Turn discharging off?">
                    {icon("alert")}
                    <div>
                        <p><b>"Turn discharging off?"</b></p>
                        <p>"The pack stops powering anything, this computer too if it runs from the pack. \
                            Turn it back on from another device: the board's WiFi hotspot, or the BMS's own app."</p>
                        <div class="actions">
                            <button class="btn danger" on:click=move |_| switch(req, Fet::Discharge, false)>"Turn discharging off"</button>
                            <button class="btn quiet" on:click=move |_| req.set(Request::None)>"Cancel"</button>
                        </div>
                    </div>
                </div>
            }.into_any(),
            Request::Pending { fet, on, .. } => view! {
                <p class="status busy">
                    <span class="spinner" aria-hidden="true"></span>
                    {match fet {
                        Fet::Balancer => format!("Asking the BMS to turn balancing {}…", if on { "on" } else { "off" }),
                        _ => format!("Asking the BMS to {} {}…", if on { "allow" } else { "block" }, fet.noun()),
                    }}
                </p>
            }.into_any(),
            Request::Failed(m) => view! {
                <p class="status bad">{icon("alert")}{m}
                    " " <button class="link-btn" on:click=move |_| req.set(Request::None)>"Dismiss"</button>
                </p>
            }.into_any(),
            Request::None => ().into_any(),
        }}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(charge: bool, discharge: bool) -> BatteryState {
        BatteryState {
            charge_fet_on: charge,
            discharge_fet_on: discharge,
            ..BatteryState::default()
        }
    }

    #[test]
    fn a_request_shows_until_the_data_catches_up() {
        let r = Request::Pending {
            fet: Fet::Charge,
            on: false,
            id: 1,
        };
        let before = data(true, true);
        assert!(!r.shown(Fet::Charge, &before));
        assert!(r.shown(Fet::Discharge, &before));
        assert_eq!(r.on_data(&before), r);
        assert_eq!(r.on_data(&data(false, true)), Request::None);
    }

    #[test]
    fn discharge_off_waits_for_confirmation() {
        let r = Request::Confirm;
        // Nothing changes until it is confirmed.
        assert!(r.shown(Fet::Discharge, &data(true, true)));
        assert!(r.shown(Fet::Charge, &data(true, true)));
        // New data doesn't drop the question.
        assert_eq!(r.on_data(&data(true, true)), Request::Confirm);
    }

    #[test]
    fn balancer_request_settles_on_the_reported_switch() {
        assert_eq!(
            Fet::Balancer.update(false),
            FetUpdate {
                balancer: Some(false),
                ..FetUpdate::default()
            }
        );
        let r = Request::Pending {
            fet: Fet::Balancer,
            on: false,
            id: 2,
        };
        let mut s = data(true, true);
        s.balancer_enabled = Some(true);
        assert!(!r.shown(Fet::Balancer, &s));
        // The FETs show the BMS's state meanwhile.
        assert!(r.shown(Fet::Charge, &s));
        assert_eq!(r.on_data(&s), r);
        s.balancer_enabled = Some(false);
        assert_eq!(r.on_data(&s), Request::None);
    }
}
