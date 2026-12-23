//! The wired UART link to the BMS: its protocol and pins.

use bms_console::{Command, LinkSettings, LinkUpdate, UartProtocol};
use board_pins::Feature;
use leptos::prelude::*;

use crate::setup::{Actions, Ctx, Info, Power, RESTARTS, Slots, pin_list};
use crate::state::Ui;
use crate::view::{icon, state_label, state_tone};

pub(crate) fn protocol_label(p: UartProtocol) -> &'static str {
    match p {
        UartProtocol::Jbd => "JBD / Xiaoxiang",
        UartProtocol::DalyA5 => "Daly (older UART protocol)",
    }
}

pub(crate) fn uart_info(ui: Ui) -> Info {
    let wired = ui.link.with(|l| l.is_some_and(|l| l.wired));
    match (pin_list(ui, Feature::Uart), ui.status.get()) {
        (Some(pins), Some(s)) if wired => Info::On(
            state_tone(s.state),
            format!("{} ({pins})", state_label(s.state)),
        ),
        _ if ui.built_in(Feature::Uart).is_some() => {
            Info::Off("For JBD and older Daly, on the board's own port.".into())
        }
        _ => Info::Off("For JBD and older Daly. Needs an isolator and 2 pins.".into()),
    }
}

/// The BMS has to be chosen first, also where the board has its own port.
pub(crate) fn uart_power(ctx: Ctx) -> Power {
    let first = match ctx.board.built_in(Feature::Uart) {
        Some(_) => "Choose your BMS",
        None => "Choose your BMS and its pins",
    };
    Power::pins(ctx, Feature::Uart, first)
}

#[component]
pub(crate) fn UartForm(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let on = Signal::derive(move || uart_info(ui).is_on());
    let protocol = RwSignal::new(
        ui.link
            .get_untracked()
            .map(|l| l.protocol)
            .unwrap_or_default(),
    );
    let save = move |()| {
        let want = LinkSettings {
            wired: true,
            protocol: protocol.get_untracked(),
        };
        ctx.run(async move {
            // Pins last: with them the board restarts, into the new link.
            let cmd = Command::Link(LinkUpdate {
                wired: Some(true),
                protocol: Some(want.protocol),
            });
            ui.clear_data();
            ui.change(cmd, move |ui| ui.link.get_untracked() == Some(want))
                .await?;
            ctx.save_pins().await
        });
    };
    let paired = move || {
        ui.status
            .with(|s| s.as_ref().is_some_and(|s| s.paired.is_some()))
    };
    view! {
        // A port on the board comes with its isolator (`BuiltIn::uart`).
        {ctx.board.built_in(Feature::Uart).is_none().then(|| view! {
            <div class="alert warn">
                {icon("alert")}
                <p>
                    <b>"Put a digital isolator in between."</b>
                    " The UART ground is the pack's B−. A plain wire can bypass the BMS's protection."
                </p>
            </div>
        })}
        <div class="fields">
            <label class="field">
                <span>"BMS"</span>
                <select on:change=move |ev| {
                    if let Some(p) = UartProtocol::parse(&event_target_value(&ev)) {
                        protocol.set(p);
                    }
                }>
                    {UartProtocol::ALL.into_iter().map(|p| view! {
                        <option value=p.as_str() selected=move || protocol.get() == p>{protocol_label(p)}</option>
                    }).collect_view()}
                </select>
            </label>
        </div>
        <Slots ctx=ctx />
        <Actions
            ctx=ctx
            on=on
            changed=Signal::derive(move || {
                ctx.pins_changed() || ui.link.get().is_some_and(|l| l.protocol != protocol.get())
            })
            ready=Signal::derive(move || ctx.pins_ready())
            save=save
            note=Signal::derive(move || match (on.get(), paired(), ctx.pins_changed()) {
                (false, true, _) => "This replaces the Bluetooth link; the pairing is kept. The board restarts to apply this, about 3 seconds.",
                (false, false, _) | (true, _, true) => RESTARTS,
                (true, _, false) => "",
            })
        />
    }
}
