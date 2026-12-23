//! The MQTT panel: the broker the readings go to.

use bms_console::{Command, MqttSettings, MqttState, MqttStatus, MqttUpdate};
use leptos::prelude::*;
use mqtt_out::settings::{MAX_HOST, MAX_PASS, MAX_USER, valid_host, valid_login};

use crate::setup::{Actions, Ctx, Info, Power};
use crate::state::Ui;
use crate::view::{Tone, icon};

/// The fields as typed in.
#[derive(Debug, Clone, PartialEq, Default)]
struct Draft {
    host: String,
    port: String,
    user: String,
    /// Empty: the saved one, or none.
    pass: String,
}

impl Draft {
    fn of(s: &MqttStatus) -> Self {
        Self {
            host: s.host.to_string(),
            port: s.port.to_string(),
            user: s.user.to_string(),
            pass: String::new(),
        }
    }

    /// The change to send, or what is wrong. `None` inside: nothing is
    /// wrong, but the address is still missing.
    fn update(&self) -> Result<MqttUpdate, Option<&'static str>> {
        let (host, user) = (self.host.trim(), self.user.trim());
        if host.is_empty() {
            return Err(None);
        }
        if !valid_host(host) {
            return Err(Some(
                "Enter only a name or an address, such as homeassistant.local or 192.168.1.5. The port has its own field.",
            ));
        }
        let port = self.port.trim().parse().ok().filter(|&p| p != 0);
        let port = port.ok_or(Some("The port is a number from 1 to 65535."))?;
        if user.is_empty() && !self.pass.is_empty() {
            return Err(Some("A password needs a user name."));
        }
        if !valid_login(user) || !valid_login(&self.pass) {
            return Err(Some("The user name and password can't have line breaks."));
        }
        let too_long = Some("The user name can be at most 32 bytes long, the password 64.");
        Ok(MqttUpdate {
            on: Some(true),
            host: Some(host.try_into().map_err(|_| too_long)?),
            port: Some(port),
            user: Some(user.try_into().map_err(|_| too_long)?),
            pass: if self.pass.is_empty() {
                None
            } else {
                Some(self.pass.as_str().try_into().map_err(|_| too_long)?)
            },
        })
    }
}

/// One line on how far the board is with the broker.
fn describe(s: &MqttStatus) -> (Tone, String) {
    let host = &s.host;
    match s.state {
        // Just switched on.
        MqttState::Off | MqttState::Connecting => (Tone::Busy, format!("Connecting to {host}")),
        MqttState::NoWifi => (Tone::Warn, "Waits for the home WiFi".into()),
        MqttState::Connected => (Tone::Good, format!("Connected to {host}")),
        MqttState::NotFound => (
            Tone::Bad,
            format!("Nothing on the network is called {host}"),
        ),
        MqttState::NoAnswer => (Tone::Bad, format!("No broker answers at {host}:{}", s.port)),
        MqttState::Denied => (
            Tone::Bad,
            "The broker refuses this user name and password".into(),
        ),
    }
}

pub(crate) fn mqtt_info(ui: Ui) -> Info {
    match ui.mqtt.get().filter(|s| s.on) {
        Some(s) => {
            let (tone, text) = describe(&s);
            Info::On(tone, text)
        }
        None => Info::Off(
            "Sends the readings to a broker. Home Assistant finds the battery there by itself."
                .into(),
        ),
    }
}

pub(crate) fn mqtt_power(ctx: Ctx) -> Power {
    let ui = ctx.ui;
    let set = move |on: bool| {
        let update = MqttUpdate {
            on: Some(on),
            ..MqttUpdate::default()
        };
        ctx.flip(ui.change(Command::Mqtt(update), move |ui| {
            ui.mqtt
                .with_untracked(|s| s.as_ref().is_some_and(|s| s.on == on))
        }));
    };
    let known = move || {
        ui.mqtt
            .with(|s| s.as_ref().is_some_and(|s| !s.host.is_empty()))
    };
    Power {
        first: Signal::derive(move || (!known()).then_some("Enter the broker's address")),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
    }
}

#[component]
pub(crate) fn MqttForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let on = Signal::derive(move || mqtt_info(ui).is_on());
    // What the board has, once it says so and whenever that changes. The
    // state changes all the time: it must not undo what is being typed.
    let board = Memo::new(move |_| ui.mqtt.with(|s| s.as_ref().map(Draft::of)));
    let draft = RwSignal::new(Draft {
        port: MqttSettings::DEFAULT_PORT.to_string(),
        ..Draft::default()
    });
    Effect::new(move || {
        if let Some(d) = board.get() {
            draft.set(d);
        }
    });
    // The board drops the password for another broker or user.
    let keeps_pass = move || {
        let same =
            |b: &Draft| draft.with(|d| (d.host.trim(), d.user.trim()) == (&*b.host, &*b.user));
        ui.mqtt.with(|s| s.as_ref().is_some_and(|s| s.secured))
            && board.with(|b| b.as_ref().is_some_and(same))
    };
    let update = Memo::new(move |_| draft.with(Draft::update));
    let save = move |()| {
        let Ok(u) = update.get_untracked() else {
            return;
        };
        let before = ui.answers.get_untracked();
        ctx.run(async move {
            ui.change(Command::Mqtt(u), move |ui| {
                ui.answers.get_untracked() != before
            })
            .await?;
            // Saved: the field is for a new password again.
            draft.update(|d| d.pass.clear());
            Ok(())
        });
    };
    let field = move |set: fn(&mut Draft, String)| {
        move |ev| draft.update(|d| set(d, event_target_value(&ev)))
    };
    view! {
        <p class="hint">
            "In Home Assistant, set up the MQTT integration first. The battery then shows up as a device. The connection isn't encrypted, so use a broker on your own network."
        </p>
        <div class="fields">
            <label class="field">
                <span>"Broker address"</span>
                <input
                    maxlength=MAX_HOST.to_string()
                    autocomplete="off"
                    autocapitalize="none"
                    spellcheck="false"
                    placeholder="homeassistant.local"
                    prop:value=move || draft.with(|d| d.host.clone())
                    on:input=field(|d, v| d.host = v)
                />
                <small>"A name or an IP address"</small>
            </label>
            <label class="field">
                <span>"Port"</span>
                <input
                    type="number"
                    class="num"
                    min="1"
                    max="65535"
                    prop:value=move || draft.with(|d| d.port.clone())
                    on:input=field(|d, v| d.port = v)
                />
                <small>{format!("Usually {}", MqttSettings::DEFAULT_PORT)}</small>
            </label>
        </div>
        <div class="fields">
            <label class="field">
                <span>"User name"</span>
                <input
                    maxlength=MAX_USER.to_string()
                    autocomplete="off"
                    autocapitalize="none"
                    spellcheck="false"
                    placeholder="None"
                    prop:value=move || draft.with(|d| d.user.clone())
                    on:input=field(|d, v| d.user = v)
                />
            </label>
            <label class="field">
                <span>"Password"</span>
                <input
                    type="password"
                    maxlength=MAX_PASS.to_string()
                    autocomplete="new-password"
                    placeholder=move || if keeps_pass() { "Unchanged" } else { "None" }
                    prop:value=move || draft.with(|d| d.pass.clone())
                    on:input=field(|d, v| d.pass = v)
                />
            </label>
        </div>
        {move || update.get().err().flatten().map(|m| view! {
            <p class="status bad">{icon("alert")}<span>{m}</span></p>
        })}
        <Actions
            ctx=ctx
            on=on
            ready=Signal::derive(move || update.with(Result::is_ok))
            changed=Signal::derive(move || board.get().is_some_and(|b| b != draft.get()))
            save=save
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(host: &str, port: &str, user: &str, pass: &str) -> Draft {
        Draft {
            host: host.into(),
            port: port.into(),
            user: user.into(),
            pass: pass.into(),
        }
    }

    #[test]
    fn checks_what_is_typed() {
        let u = draft(" homeassistant.local ", "1883", "me", "")
            .update()
            .unwrap();
        assert_eq!(u.host.as_deref(), Some("homeassistant.local"));
        // An empty password keeps the saved one.
        assert_eq!((u.on, u.pass), (Some(true), None));
        assert_eq!(draft("", "1883", "", "").update(), Err(None));
        for bad in [
            draft("mqtt://broker", "1883", "", ""),
            draft("broker:1883", "1883", "", ""),
            draft("broker", "0", "", ""),
            draft("broker", "", "", ""),
            draft("broker", "1883", "", "secret"),
            draft("broker", "1883", &"ü".repeat(17), ""),
        ] {
            assert!(matches!(bad.update(), Err(Some(_))), "{bad:?}");
        }
    }

    #[test]
    fn says_what_is_wrong_with_the_broker() {
        let s = |state| MqttStatus {
            on: true,
            host: "broker".try_into().unwrap(),
            port: 1884,
            user: Default::default(),
            secured: false,
            state,
        };
        assert_eq!(
            describe(&s(MqttState::NoAnswer)).1,
            "No broker answers at broker:1884"
        );
        assert_eq!(describe(&s(MqttState::Connected)).0, Tone::Good);
        assert_eq!(describe(&s(MqttState::Denied)).0, Tone::Bad);
    }
}
