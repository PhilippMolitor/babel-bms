//! The network UPS panel: when the devices on the network are told that the
//! power is out, and to shut down.

use bms_console::{Command, HidSettings, HidUpdate, NutStatus, OnBattery};
use leptos::prelude::*;

use crate::levels::Levels;
use crate::setup::{Actions, Ctx, Info, Power};
use crate::state::Ui;
use crate::view::Tone;

fn mode_detail(m: OnBattery) -> &'static str {
    match m {
        OnBattery::WhenLow => {
            "Until the pack reaches the warning level, devices see mains power and the charge. From there they see a power cut."
        }
        OnBattery::Always => {
            "Any discharge counts as a power cut. Fits a pack that only takes over when the mains fail. Some devices shut down a few minutes later, whatever the charge."
        }
        OnBattery::Never => "Shows the charge only. No device shuts down because of the pack.",
    }
}

fn describe(s: &NutStatus) -> (Tone, String) {
    match (s.reachable, s.clients) {
        (false, _) => (Tone::Warn, "Waits for the home WiFi".into()),
        (true, 0) => (Tone::Good, "Ready, no device is connected".into()),
        (true, 1) => (Tone::Good, "1 device is connected".into()),
        (true, n) => (Tone::Good, format!("{n} devices are connected")),
    }
}

pub(crate) fn nut_info(ui: Ui) -> Info {
    match ui.nut.get().filter(|s| s.settings.enabled) {
        Some(s) => {
            let (tone, text) = describe(&s);
            Info::On(tone, text)
        }
        None => Info::Off(
            "A NAS or a computer on the network sees the pack as a UPS and shuts down in time."
                .into(),
        ),
    }
}

pub(crate) fn nut_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    let set = move |enabled: bool| {
        let update = HidUpdate {
            enabled: Some(enabled),
            ..HidUpdate::default()
        };
        ctx.flip(ui.change(Command::Nut(update), move |ui| {
            ui.nut
                .get_untracked()
                .is_some_and(|s| s.settings.enabled == enabled)
        }));
    };
    Power {
        first: Signal::stored(None),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
    }
}

#[component]
pub(crate) fn NutForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let draft = RwSignal::new(HidSettings::default());
    // What the board has, once it says so and whenever that changes.
    let board = Memo::new(move |_| ui.nut.get().map(|s| s.settings));
    Effect::new(move || {
        if let Some(s) = board.get() {
            draft.set(s);
        }
    });
    let valid = RwSignal::new(true);
    let save = move |()| {
        let want = draft.get_untracked();
        let update = HidUpdate {
            enabled: None,
            on_battery: Some(want.on_battery),
            warning_percent: Some(want.warning_percent),
            shutdown_percent: Some(want.shutdown_percent),
        };
        ctx.run(ui.change(Command::Nut(update), move |ui| {
            ui.nut.get_untracked().is_some_and(|s| s.settings == want)
        }));
    };
    view! {
        <p class="hint">
            "Works with everything that reads a NUT server, such as Synology and QNAP. On the device, enter this board's network address. If it asks: the UPS is called \u{201c}ups\u{201d}, the port is 3493, and any user name and password work."
        </p>
        <Levels
            name="nut-on-battery"
            question="When should devices see a power cut?"
            detail=mode_detail
            tag=|m| (m == OnBattery::default()).then(|| "Recommended".to_string())
            warning_hint=Signal::derive(move || if draft.get().on_battery == OnBattery::WhenLow {
                "Devices see a power cut from here.".to_string()
            } else {
                "Some devices show this level.".to_string()
            })
            shutdown_hint="Devices are told to shut down."
            draft=draft
            valid=valid
        />
        <Actions
            ctx=ctx
            on=Signal::derive(move || nut_info(ui).is_on())
            ready=valid
            changed=Signal::derive(move || board.get().is_some_and(|s| s != draft.get()))
            save=save
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_devices() {
        let s = |reachable, clients| NutStatus {
            settings: HidSettings::default(),
            reachable,
            clients,
        };
        assert_eq!(describe(&s(false, 0)).0, Tone::Warn);
        assert_eq!(describe(&s(true, 1)).1, "1 device is connected");
        assert_eq!(describe(&s(true, 2)).1, "2 devices are connected");
    }
}
