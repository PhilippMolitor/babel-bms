//! When a computer is told that it runs on the pack, and to shut down: the
//! same choice for the USB battery and the network UPS.

use bms_console::{HidSettings, OnBattery};
use leptos::prelude::*;

use crate::number::NumberField;

fn mode_title(m: OnBattery) -> &'static str {
    match m {
        OnBattery::WhenLow => "Only when low",
        OnBattery::Always => "Whenever the pack discharges",
        OnBattery::Never => "Never",
    }
}

/// The levels, kept valid while one of them is edited: the shutdown level
/// stays below the warning level.
fn set_warning(s: &mut HidSettings, v: u8) {
    s.warning_percent = v.clamp(2, HidSettings::MAX_WARNING);
    if s.shutdown_percent >= s.warning_percent {
        s.shutdown_percent = s.warning_percent - 1;
    }
}

fn set_shutdown(s: &mut HidSettings, v: u8) {
    s.shutdown_percent = v.clamp(1, HidSettings::MAX_WARNING - 1);
    if s.warning_percent <= s.shutdown_percent {
        s.warning_percent = s.shutdown_percent + 1;
    }
}

#[component]
pub(crate) fn Levels(
    /// Tells the radio buttons of two forms apart.
    name: &'static str,
    question: &'static str,
    detail: fn(OnBattery) -> &'static str,
    /// Said next to a choice, such as "Recommended".
    #[prop(into)]
    tag: Callback<OnBattery, Option<String>>,
    /// What happens at the warning level.
    #[prop(into)]
    warning_hint: Signal<String>,
    /// What happens at the shutdown level.
    shutdown_hint: &'static str,
    draft: RwSignal<HidSettings>,
    /// Whether what is typed can be saved.
    valid: RwSignal<bool>,
) -> impl IntoView {
    let edit = move |f: &dyn Fn(&mut HidSettings)| draft.update(|d| f(d));
    let mode = move || draft.get().on_battery;
    let (warning_ok, shutdown_ok) = (RwSignal::new(true), RwSignal::new(true));
    // The levels are hidden, and unused, with "Never".
    Effect::new(move || {
        valid.set(mode() == OnBattery::Never || (warning_ok.get() && shutdown_ok.get()));
    });
    view! {
        <fieldset class="choices">
            <legend>{question}</legend>
            {[OnBattery::WhenLow, OnBattery::Always, OnBattery::Never].into_iter().map(|m| view! {
                <label class="choice">
                    <input
                        type="radio"
                        name=name
                        value=m.as_str()
                        prop:checked=move || mode() == m
                        on:change=move |_| edit(&|s| s.on_battery = m)
                    />
                    <b>{mode_title(m)}{move || tag.run(m).map(|t| view! { <span class="tag">{t}</span> })}</b>
                    <small>{detail(m)}</small>
                </label>
            }).collect_view()}
        </fieldset>
        <div class="fields" hidden=move || mode() == OnBattery::Never>
            <NumberField
                label="Low battery at (%)"
                hint=warning_hint
                min=2
                max=HidSettings::MAX_WARNING
                value=Signal::derive(move || draft.get().warning_percent)
                set=move |v| edit(&|s| set_warning(s, v))
                valid=warning_ok
            />
            <NumberField
                label="Shut down at (%)"
                hint=shutdown_hint.to_string()
                min=1
                max=HidSettings::MAX_WARNING - 1
                value=Signal::derive(move || draft.get().shutdown_percent)
                set=move |v| edit(&|s| set_shutdown(s, v))
                valid=shutdown_ok
            />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_stay_apart() {
        let mut s = HidSettings::default();
        set_warning(&mut s, 3);
        assert_eq!((s.warning_percent, s.shutdown_percent), (3, 2));
        set_shutdown(&mut s, 50);
        assert_eq!((s.warning_percent, s.shutdown_percent), (51, 50));
        set_warning(&mut s, 0);
        assert_eq!((s.warning_percent, s.shutdown_percent), (2, 1));
        set_shutdown(&mut s, 200);
        assert_eq!(
            (s.warning_percent, s.shutdown_percent),
            (HidSettings::MAX_WARNING, HidSettings::MAX_WARNING - 1)
        );
        assert!(s.is_valid());
    }
}
