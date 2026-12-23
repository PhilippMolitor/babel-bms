//! Alarms: the rules ("charge below 10 %"), and the buzzer and output pin
//! they act on. What a rule is and when it fires is in `bms-alarms`; here
//! each is a row that reads as a sentence and opens into a form.

use bms_alarms::{Active, Buzzer, Limit, MAX_RULES, Metric, Rule, Side, Sound, Trigger};
use bms_console::{AlarmAction, AlarmOutput, AlarmRules, AlarmsUpdate, Command};
use bms_core::BatteryState;
use board_pins::{Feature, Wiring};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::send;
use crate::setup::{
    Actions, BoardSide, Ctx, FeatureRow, Info, Power, PowerSwitch, RESTARTS, Row, Slots, feat_name,
    pin_list,
};
use crate::state::Ui;
use crate::view::{Tone, icon};

/// What the buzzer and the output need before they can be on.
const PIN: &str = "Choose its pin";

/// What a new buzzer and a new output start as.
pub(crate) const BUZZER: Buzzer = Buzzer::Level(Active::High);
pub(crate) const OUT: Active = Active::High;

/// What a rule watches: one of the readings, or one of the two things
/// without a limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Watch {
    Reading(Metric),
    Fault,
    NoData,
}

impl Watch {
    fn all() -> impl Iterator<Item = Self> {
        let readings = Metric::ALL.into_iter().map(Self::Reading);
        readings.chain([Self::Fault, Self::NoData])
    }

    fn of(t: &Trigger) -> Self {
        match t {
            Trigger::Limit(l) => Self::Reading(l.metric),
            Trigger::Fault => Self::Fault,
            Trigger::NoData => Self::NoData,
        }
    }

    /// Its value in the form's list.
    fn id(self) -> &'static str {
        match self {
            Self::Reading(m) => m.as_str(),
            Self::Fault => "fault",
            Self::NoData => "no-data",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Reading(Metric::Soc) => "Charge level",
            Self::Reading(Metric::Cell) => "Cell voltage",
            Self::Reading(Metric::Delta) => "Difference between cells",
            Self::Reading(Metric::Voltage) => "Pack voltage",
            Self::Reading(Metric::Charge) => "Charging current",
            Self::Reading(Metric::Discharge) => "Discharging current",
            Self::Reading(Metric::Temperature) => "Temperature",
            Self::Fault => "BMS protection",
            Self::NoData => "No data from the BMS",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Reading(Metric::Temperature) => "thermo",
            Self::Reading(Metric::Charge | Metric::Discharge) => "bolt",
            Self::Reading(_) => "battery",
            Self::Fault => "alert",
            Self::NoData => "unlink",
        }
    }

    /// The side most alarms on it are for.
    fn usual_side(self) -> Side {
        match self {
            Self::Reading(Metric::Soc | Metric::Cell | Metric::Voltage) => Side::Below,
            _ => Side::Above,
        }
    }
}

/// How a reading is typed and shown: `per` of its base unit make one of
/// `suffix`, with as many decimals as that takes (`places`, so nothing a
/// board has is rounded away), of which `kept` always show.
struct Unit {
    suffix: &'static str,
    per: i32,
    places: usize,
    kept: usize,
}

const fn unit(m: Metric) -> Unit {
    let (suffix, per, places, kept) = match m {
        Metric::Soc => ("%", 1, 0, 0),
        Metric::Cell => ("V", 1000, 3, 2),
        Metric::Delta => ("mV", 1, 0, 0),
        Metric::Voltage => ("V", 1000, 3, 0),
        Metric::Charge | Metric::Discharge => ("A", 1000, 3, 0),
        Metric::Temperature => ("°C", 10, 1, 0),
    };
    Unit {
        suffix,
        per,
        places,
        kept,
    }
}

/// A reading without its unit, as typed into the form: `3.60`.
fn number(m: Metric, v: i32) -> String {
    let u = unit(m);
    let mut s = format!("{:.*}", u.places, f64::from(v) / f64::from(u.per));
    if let Some(dot) = s.find('.') {
        let least = if u.kept == 0 { dot } else { dot + 1 + u.kept };
        let trimmed = s.trim_end_matches('0').trim_end_matches('.').len();
        s.truncate(trimmed.max(least));
    }
    s
}

/// A reading with its unit: `3.60 V`.
fn amount(m: Metric, v: i32) -> String {
    format!("{} {}", number(m, v), unit(m).suffix)
}

/// The number typed for `m`, in its base unit. A comma counts as a point.
fn typed(m: Metric, text: &str) -> Option<i32> {
    let v: f64 = text.trim().replace(',', ".").parse().ok()?;
    let v = (v * f64::from(unit(m).per)).round();
    (v.is_finite() && m.range().contains(&(v as i32))).then_some(v as i32)
}

fn side_word(side: Side) -> &'static str {
    match side {
        Side::Above => "above",
        Side::Below => "below",
    }
}

/// A rule as a sentence: `Lowest cell below 3.00 V`.
fn title(t: &Trigger) -> String {
    let l = match t {
        Trigger::Limit(l) => l,
        Trigger::Fault => return "The BMS reports a protection".into(),
        Trigger::NoData => return "No data from the BMS".into(),
    };
    let above = l.side == Side::Above;
    let what = match l.metric {
        Metric::Soc => "Charge",
        Metric::Cell if above => "Highest cell",
        Metric::Cell => "Lowest cell",
        Metric::Delta => "Difference between cells",
        Metric::Voltage => "Pack voltage",
        Metric::Charge => "Charging current",
        Metric::Discharge => "Discharging current",
        Metric::Temperature if above => "Highest temperature",
        Metric::Temperature => "Lowest temperature",
    };
    format!("{what} {} {}", side_word(l.side), amount(l.metric, l.at))
}

fn seconds(secs: u16) -> String {
    match secs {
        s if s >= 120 && s % 60 == 0 => format!("{} minutes", s / 60),
        60 => "1 minute".into(),
        1 => "1 second".into(),
        s => format!("{s} seconds"),
    }
}

/// What a rule does once it holds: `After 5 seconds: beeps until it ends,
/// switches the output`.
fn does(r: &Rule) -> String {
    let sound = match r.sound {
        Sound::None => None,
        Sound::Once => Some("beeps three times"),
        Sound::Repeat => Some("beeps until it ends"),
    };
    let out = r.out.then_some("switches the output");
    let acts: Vec<_> = sound.into_iter().chain(out).collect();
    let acts = if acts.is_empty() {
        "only shows here".into()
    } else {
        acts.join(", ")
    };
    if r.secs == 0 {
        let mut c = acts.chars();
        let first = c.next().map(|f| f.to_ascii_uppercase());
        first.into_iter().chain(c).collect()
    } else {
        format!("After {}: {acts}", seconds(r.secs))
    }
}

/// What a rule wants that has no pin yet.
fn missing(r: &Rule, buzzer: bool, out: bool) -> Option<&'static str> {
    match (r.sound != Sound::None && !buzzer, r.out && !out) {
        (true, true) => Some("No buzzer and no output set up yet"),
        (true, false) => Some("No buzzer set up yet"),
        (false, true) => Some("No output set up yet"),
        (false, false) => None,
    }
}

/// A rule while it is being typed.
#[derive(Debug, Clone, PartialEq)]
struct Form {
    watch: Watch,
    side: Side,
    at: String,
    /// Empty: after the usual gap.
    clear: String,
    secs: String,
    sound: Sound,
    out: bool,
}

/// The field that keeps a form from being a rule, and what to type there.
#[derive(Debug, Clone, PartialEq)]
enum Wrong {
    At(String),
    Clear(String),
    Secs(String),
}

impl Form {
    fn of(r: &Rule) -> Self {
        let watch = Watch::of(&r.trigger);
        let (side, at, clear) = match &r.trigger {
            Trigger::Limit(l) => {
                let usual = Limit::new(l.metric, l.side, l.at).clear;
                let clear = (l.clear != usual).then(|| number(l.metric, l.clear));
                (l.side, number(l.metric, l.at), clear.unwrap_or_default())
            }
            _ => (watch.usual_side(), String::new(), String::new()),
        };
        Self {
            watch,
            side,
            at,
            clear,
            secs: r.secs.to_string(),
            sound: r.sound,
            out: r.out,
        }
    }

    /// What "Add alarm" starts with: it beeps if there is a buzzer.
    fn fresh(buzzer: bool) -> Self {
        let limit = Limit::new(Metric::Soc, Side::Below, 20);
        Self {
            sound: if buzzer { Sound::Repeat } else { Sound::None },
            ..Self::of(&Rule::new(Trigger::Limit(limit)))
        }
    }

    /// Watches something else: its usual side and wait, and no limit yet,
    /// as the old one was in another unit.
    fn watch(&mut self, watch: Watch) {
        if watch == self.watch {
            return;
        }
        let trigger = match watch {
            Watch::Fault => Trigger::Fault,
            Watch::NoData => Trigger::NoData,
            Watch::Reading(m) => Trigger::Limit(Limit::new(m, watch.usual_side(), 0)),
        };
        self.watch = watch;
        self.side = watch.usual_side();
        self.at.clear();
        self.clear.clear();
        self.secs = Rule::new(trigger).secs.to_string();
    }

    /// The limit typed so far, ending after the usual gap.
    fn limit(&self) -> Option<Limit> {
        let Watch::Reading(m) = self.watch else {
            return None;
        };
        Some(Limit::new(m, self.side, typed(m, &self.at)?))
    }

    fn rule(&self) -> Result<Rule, Wrong> {
        let trigger = match self.watch {
            Watch::Fault => Trigger::Fault,
            Watch::NoData => Trigger::NoData,
            Watch::Reading(m) => {
                let range = m.range();
                let (low, high) = (amount(m, *range.start()), number(m, *range.end()));
                let mut limit = self.limit().ok_or_else(|| {
                    Wrong::At(format!("Enter a number from {high} down to {low}."))
                })?;
                if !self.clear.trim().is_empty() {
                    let back = match self.side {
                        Side::Above => "at or below",
                        Side::Below => "at or above",
                    };
                    let wrong = || Wrong::Clear(format!("Enter a number {back} the limit."));
                    limit.clear = typed(m, &self.clear).ok_or_else(wrong)?;
                    if !limit.is_valid() {
                        return Err(wrong());
                    }
                }
                Trigger::Limit(limit)
            }
        };
        let secs = self.secs.trim().parse().ok();
        let secs = secs.filter(|s| *s <= Rule::MAX_SECS).ok_or_else(|| {
            Wrong::Secs(format!("Enter whole seconds from 0 to {}.", Rule::MAX_SECS))
        })?;
        Ok(Rule {
            trigger,
            secs,
            sound: self.sound,
            out: self.out,
        })
    }
}

fn pin_set(ui: Ui, f: Feature) -> bool {
    ui.pins.with(|p| p.is_some_and(|p| p.pins.get(f).is_some()))
}

pub(crate) fn alarms_info(ui: Ui) -> Info {
    let counts = ui.alarms.with(|a| {
        let a = a.as_ref().filter(|a| a.settings.enabled)?;
        let rules = a.settings.rules.0.len();
        Some(((0..rules).filter(|i| a.is_active(*i)).count(), rules))
    });
    let Some(counts) = counts else {
        return Info::Off(
            "Beeps a buzzer or switches a relay when the pack crosses a limit you set, \
             such as charge below 10 %."
                .into(),
        );
    };
    match counts {
        (0, 0) => Info::On(Tone::Muted, "On, no alarms yet".into()),
        (0, 1) => Info::On(Tone::Good, "Watching 1 alarm".into()),
        (0, n) => Info::On(Tone::Good, format!("Watching {n} alarms")),
        (1, _) => Info::On(Tone::Warn, "1 alarm active".into()),
        (n, _) => Info::On(Tone::Warn, format!("{n} alarms active")),
    }
}

/// Said on a pin's row while the alarms are switched off.
fn while_off(ui: Ui, part: String) -> Info {
    if ui
        .alarms
        .with(|a| a.as_ref().is_some_and(|a| a.settings.enabled))
    {
        Info::On(Tone::Good, part)
    } else {
        Info::On(Tone::Muted, format!("{part}, alarms are off"))
    }
}

fn buzzer_info(ui: Ui) -> Info {
    let kind = ui.pins.get().and_then(|p| p.pins.buzzer());
    match kind.zip(pin_list(ui, Feature::Buzzer)) {
        Some(((Buzzer::Tone, _), pin)) => while_off(ui, format!("Passive buzzer ({pin})")),
        Some(((Buzzer::Level(_), _), pin)) => while_off(ui, format!("Active buzzer ({pin})")),
        None => Info::Off("Beeps for the alarms you choose. Needs 1 pin.".into()),
    }
}

fn out_info(ui: Ui) -> Info {
    let level = ui.pins.get().and_then(|p| p.pins.alarm_out());
    match level.zip(pin_list(ui, Feature::AlarmOut)) {
        Some(((Active::High, _), pin)) => while_off(ui, format!("On is high ({pin})")),
        Some(((Active::Low, _), pin)) => while_off(ui, format!("On is low ({pin})")),
        None => {
            Info::Off("Stays on while an alarm lasts: a relay, a lamp, a fan. Needs 1 pin.".into())
        }
    }
}

/// Sends changed alarms and waits until the board has them.
async fn change(ui: Ui, update: AlarmsUpdate) -> Result<(), String> {
    let now = ui.alarms.get_untracked().map(|a| a.settings);
    let want = update.apply(&now.ok_or("The board didn't say which alarms it has.")?);
    ui.change(Command::Alarms(update), move |ui| {
        ui.alarms
            .with_untracked(|a| a.as_ref().is_some_and(|a| a.settings == want))
    })
    .await
}

fn act(action: AlarmAction) {
    send(Command::Alarms(AlarmsUpdate {
        action: Some(action),
        ..AlarmsUpdate::default()
    }));
}

/// The rule being edited: its place in the list, or a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Editing {
    Rule(usize),
    New,
}

#[component]
pub(crate) fn AlarmsTab(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let on = Memo::new(move |_| {
        ui.alarms
            .with(|a| a.as_ref().is_some_and(|a| a.settings.enabled))
    });
    // Only a saved change redraws the list: an alarm that starts or ends
    // must not take a half-typed rule away.
    let rules = Memo::new(move |_| {
        ui.alarms
            .with(|a| a.as_ref().map(|a| a.settings.rules.clone()))
            .unwrap_or_default()
    });
    let editing = RwSignal::new(None::<Editing>);
    let switch = |enabled| {
        Callback::new(move |()| {
            let update = AlarmsUpdate {
                enabled: Some(enabled),
                ..AlarmsUpdate::default()
            };
            ctx.flip(change(ui, update));
        })
    };
    let power = Power {
        first: Signal::stored(None),
        on: switch(true),
        off: switch(false),
    };
    let info = Signal::derive(move || alarms_info(ui));
    let full = move || rules.with(|r| r.0.len() >= MAX_RULES);
    view! {
        <div class="setup" class:editing=move || ctx.draft.with(Option::is_some)>
            <div class="features">
                <section class="group">
                    <div class="feat-head">
                        {icon("bell")}
                        {feat_name(Row::Alarms, info)}
                        <PowerSwitch ctx=ctx row=Row::Alarms info=info power=power />
                    </div>
                    <Show when=move || on.get()>
                        <div class="rules">
                            {move || rules.get().0.into_iter().enumerate().map(|(i, rule)| view! {
                                <RuleRow ctx=ctx rules=rules at=Editing::Rule(i) rule=rule editing=editing />
                            }).collect_view()}
                            <Show when=move || editing.get() == Some(Editing::New)>
                                <RuleRow ctx=ctx rules=rules at=Editing::New
                                    rule=Rule::new(Trigger::Fault) editing=editing />
                            </Show>
                        </div>
                        <Show when=move || rules.with(|r| r.0.is_empty()) && editing.get().is_none()>
                            <p class="empty">"No alarms yet. Each one watches a reading and beeps, switches the output, or both."</p>
                        </Show>
                        <Show when=move || editing.get() != Some(Editing::New)>
                        <div class="actions">
                            <button type="button" class="btn" disabled=move || full() || ctx.saving()
                                on:click=move |_| editing.set(Some(Editing::New))>
                                {icon("plus")}"Add alarm"
                            </button>
                            <Show when=full>
                                <span class="hint">{format!("The board keeps up to {MAX_RULES}.")}</span>
                            </Show>
                        </div>
                        </Show>
                    </Show>
                </section>
                <section class="group">
                    <h2>"What an alarm switches"</h2>
                    <FeatureRow ctx=ctx row=Row::Buzzer info=Signal::derive(move || buzzer_info(ui))
                        power=Power::pins(ctx, Feature::Buzzer, PIN)>
                        <BuzzerForm ctx=ctx />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::AlarmOut info=Signal::derive(move || out_info(ui))
                        power=Power::pins(ctx, Feature::AlarmOut, PIN)>
                        <OutForm ctx=ctx />
                    </FeatureRow>
                </section>
            </div>
            <BoardSide ctx=ctx />
        </div>
    }
}

/// One rule: a sentence, what it does, and its form once opened.
#[component]
fn RuleRow(
    ctx: Ctx,
    rules: Memo<AlarmRules>,
    at: Editing,
    rule: Rule,
    editing: RwSignal<Option<Editing>>,
) -> impl IntoView {
    let ui = ctx.ui;
    let open = Memo::new(move |_| editing.get() == Some(at));
    let is_active = move || match at {
        Editing::Rule(i) => ui
            .alarms
            .with(|a| a.as_ref().is_some_and(|a| a.is_active(i))),
        Editing::New => false,
    };
    let ringing = move || ui.alarms.with(|a| a.as_ref().is_some_and(|a| a.ringing));
    let lacks = move || {
        let pin = |f| pin_set(ui, f);
        missing(&rule, pin(Feature::Buzzer), pin(Feature::AlarmOut))
    };
    let (name, what) = match at {
        Editing::Rule(_) => (title(&rule.trigger), Watch::of(&rule.trigger).icon()),
        Editing::New => ("New alarm".into(), "plus"),
    };
    let label = name.clone();
    view! {
        <div class="feat rule" class:open=open class:on=is_active>
            <div class="feat-head">
                {icon(what)}
                <span class="feat-name">
                    <b>{name}</b>
                    {(at != Editing::New).then(|| view! {
                        {move || if is_active() {
                            view! { <small class="st"><i class="dot warn"></i>"Active now. "{does(&rule)}</small> }.into_any()
                        } else if let Some(lacks) = lacks() {
                            view! { <small class="st"><i class="dot warn"></i>{lacks}". "{does(&rule)}</small> }.into_any()
                        } else {
                            view! { <small>{does(&rule)}</small> }.into_any()
                        }}
                    })}
                </span>
                <Show when=move || rule.sound == Sound::Repeat && is_active() && ringing()>
                    <button type="button" class="btn" on:click=move |_| act(AlarmAction::Silence)>"Silence"</button>
                </Show>
                {(at != Editing::New).then(|| view! {
                    <button
                        type="button"
                        class="btn"
                        aria-expanded=move || open.get().to_string()
                        aria-label=move || format!("{} {label}", if open.get() { "Close" } else { "Edit" })
                        disabled=move || ctx.saving()
                        on:click=move |_| editing.set((!open.get_untracked()).then_some(at))
                    >{move || if open.get() { "Close" } else { "Edit" }}</button>
                })}
            </div>
            <Show when=move || open.get()>
                <div class="feat-body">
                    <RuleForm ctx=ctx rules=rules at=at rule=rule editing=editing />
                </div>
            </Show>
        </div>
    }
}

/// A group of buttons of which one is pressed.
fn segments<T: Copy + PartialEq + Send + Sync + 'static>(
    label: &'static str,
    choices: &[(&'static str, T)],
    now: Signal<T>,
    set: Callback<T>,
) -> impl IntoView + use<T> {
    let buttons = choices.iter().map(|&(text, value)| {
        view! {
            <button type="button" class="segment" aria-pressed=move || (now.get() == value).to_string()
                on:click=move |_| set.run(value)>{text}</button>
        }
    });
    view! {
        <div class="segmented" role="group" aria-label=label>{buttons.collect_view()}</div>
    }
}

#[component]
fn RuleForm(
    ctx: Ctx,
    rules: Memo<AlarmRules>,
    at: Editing,
    rule: Rule,
    editing: RwSignal<Option<Editing>>,
) -> impl IntoView {
    let ui = ctx.ui;
    let buzzer = move || pin_set(ui, Feature::Buzzer);
    let saved = match at {
        Editing::Rule(_) => Form::of(&rule),
        Editing::New => Form::fresh(untrack(buzzer)),
    };
    let form = RwSignal::new(saved.clone());
    let built = Memo::new(move |_| form.with(Form::rule));
    // Nothing is wrong with a field nobody has typed in yet.
    let touched = RwSignal::new(false);
    let wrong = move || built.get().err().filter(|_| touched.get());
    let changed = move || at == Editing::New || form.with(|f| *f != saved);
    let (busy, failed) = (RwSignal::new(false), RwSignal::new(None::<String>));
    let send_rules = move |next: AlarmRules| {
        busy.set(true);
        failed.set(None);
        spawn_local(async move {
            let update = AlarmsUpdate {
                rules: Some(next),
                ..AlarmsUpdate::default()
            };
            match change(ui, update).await {
                // The saved list draws its rows anew.
                Ok(()) => editing.set(None),
                Err(e) => {
                    failed.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };
    let save = move |_| {
        let Ok(rule) = built.get_untracked() else {
            return touched.set(true);
        };
        let mut next = rules.get_untracked();
        match at {
            Editing::Rule(i) => {
                if let Some(old) = next.0.get_mut(i) {
                    *old = rule;
                }
            }
            Editing::New => {
                if next.0.push(rule).is_err() {
                    return failed.set(Some(format!("The board keeps up to {MAX_RULES} alarms.")));
                }
            }
        }
        send_rules(next);
    };
    let delete = move |_| {
        let mut next = rules.get_untracked();
        if let Editing::Rule(i) = at
            && i < next.0.len()
        {
            next.0.remove(i);
        }
        send_rules(next);
    };
    let metric = Memo::new(move |_| match form.with(|f| f.watch) {
        Watch::Reading(m) => Some(m),
        _ => None,
    });
    let text = move |ev, put: fn(&mut Form, String)| {
        touched.set(true);
        form.update(|f| put(f, event_target_value(&ev)));
    };
    // What the pack reads where the limit goes, while there is a reading.
    let reading = move || {
        let m = metric.get()?;
        let limit = Limit::new(m, form.with(|f| f.side), 0);
        let live = ui.is_live();
        let v = ui.data.with(|d: &Option<BatteryState>| {
            d.as_ref().filter(|_| live).and_then(|s| limit.reading(s))
        })?;
        Some(format!("Now {}", amount(m, v)))
    };
    let usual_end = move || form.with(Form::limit).map(|l| (l.metric, l.clear));
    // Without readings every other alarm ends, and the output goes off.
    let unguarded = move || {
        let guarded = |r: &Rule| r.trigger == Trigger::NoData && r.out;
        form.with(|f| f.out && f.watch != Watch::NoData) && !rules.with(|r| r.0.iter().any(guarded))
    };
    view! {
        <div class="fields rule-fields">
            <label class="field">
                <span>"Watch"</span>
                <select on:change=move |ev| {
                    let id = event_target_value(&ev);
                    if let Some(w) = Watch::all().find(|w| w.id() == id) {
                        form.update(|f| f.watch(w));
                        touched.set(false);
                    }
                }>
                    {Watch::all().map(|w| view! {
                        <option value=w.id() selected=move || form.with(|f| f.watch == w)>{w.label()}</option>
                    }).collect_view()}
                </select>
                <small>{move || match form.with(|f| f.watch) {
                    Watch::Reading(Metric::Cell) => "The highest cell for above, the lowest for below",
                    Watch::Reading(Metric::Temperature) => "The warmest sensor for above, the coldest for below",
                    Watch::Fault => "Any protection the BMS reports, such as overvoltage or a short circuit",
                    Watch::NoData => "The BMS is out of reach, off or unplugged. All other alarms end then",
                    _ => "",
                }}</small>
            </label>
            <Show when=move || metric.get().is_some()>
                <div class="field">
                    <span>"Alarm when it is"</span>
                    {segments(
                        "Alarm when it is",
                        &[("Below", Side::Below), ("Above", Side::Above)],
                        Signal::derive(move || form.with(|f| f.side)),
                        Callback::new(move |s| form.update(|f| f.side = s)),
                    )}
                </div>
                <label class="field">
                    <span>"Limit"</span>
                    <span class="with-unit">
                        <input type="text" inputmode="decimal" class="num"
                            aria-invalid=move || matches!(wrong(), Some(Wrong::At(_))).to_string()
                            prop:value=move || form.with(|f| f.at.clone())
                            on:input=move |ev| text(ev, |f, v| f.at = v) />
                        <i>{move || metric.get().map(|m| unit(m).suffix)}</i>
                    </span>
                    {move || match wrong() {
                        Some(Wrong::At(e)) => view! { <small class="field-error" role="alert">{e}</small> }.into_any(),
                        _ => view! { <small>{reading}</small> }.into_any(),
                    }}
                </label>
                <label class="field">
                    <span>"Ends again at"</span>
                    <span class="with-unit">
                        <input type="text" inputmode="decimal" class="num"
                            placeholder=move || usual_end().map(|(m, v)| number(m, v)).unwrap_or_default()
                            aria-invalid=move || matches!(wrong(), Some(Wrong::Clear(_))).to_string()
                            prop:value=move || form.with(|f| f.clear.clone())
                            on:input=move |ev| text(ev, |f, v| f.clear = v) />
                        <i>{move || metric.get().map(|m| unit(m).suffix)}</i>
                    </span>
                    {move || match wrong() {
                        Some(Wrong::Clear(e)) => view! { <small class="field-error" role="alert">{e}</small> }.into_any(),
                        _ => view! { <small>{move || match usual_end() {
                            Some((m, v)) => format!("Leave empty for {}", amount(m, v)),
                            None => "Leave empty for the usual gap".into(),
                        }}</small> }.into_any(),
                    }}
                </label>
            </Show>
            <label class="field">
                <span>"Has to last"</span>
                <span class="with-unit">
                    <input type="text" inputmode="numeric" class="num"
                        aria-invalid=move || matches!(wrong(), Some(Wrong::Secs(_))).to_string()
                        prop:value=move || form.with(|f| f.secs.clone())
                        on:input=move |ev| text(ev, |f, v| f.secs = v) />
                    <i>"s"</i>
                </span>
                {move || match wrong() {
                    Some(Wrong::Secs(e)) => view! { <small class="field-error" role="alert">{e}</small> }.into_any(),
                    _ => view! { <small>"Before the alarm starts"</small> }.into_any(),
                }}
            </label>
        </div>
        <h3>"Then"</h3>
        <div class="fields then">
            <div class="field">
                <span>"Buzzer"</span>
                {segments(
                    "Buzzer",
                    &[("Quiet", Sound::None), ("Three beeps", Sound::Once), ("Until it ends", Sound::Repeat)],
                    Signal::derive(move || form.with(|f| f.sound)),
                    Callback::new(move |s| form.update(|f| f.sound = s)),
                )}
                <small>{move || match form.with(|f| f.sound) {
                    Sound::None => "",
                    _ if !buzzer() => "No buzzer set up yet, see below",
                    Sound::Once => "",
                    Sound::Repeat => "Three beeps every 4 seconds; BOOT on the board silences it",
                }}</small>
            </div>
            <div class="field">
                <span>"Output"</span>
                <label class="check">
                    <input type="checkbox" class="switch"
                        prop:checked=move || form.with(|f| f.out)
                        on:change=move |ev| form.update(|f| f.out = event_target_checked(&ev)) />
                    "On while the alarm lasts"
                </label>
                <small>{move || if form.with(|f| f.out) && !pin_set(ui, Feature::AlarmOut) {
                    "No output set up yet, see below"
                } else if unguarded() {
                    "It goes off when the BMS stops sending. If it has to stay on then, add an alarm for \"No data from the BMS\""
                } else {
                    ""
                }}</small>
            </div>
        </div>
        {move || failed.get().map(|e| view! {
            <p class="status bad" role="alert">{icon("alert")}<span>{e}</span></p>
        })}
        <div class="actions">
            <button type="button" class="btn primary"
                disabled=move || busy.get() || ctx.saving() || !changed() || wrong().is_some()
                on:click=save>
                {move || if busy.get() { "Saving…" } else { "Save" }}
            </button>
            <button type="button" class="btn quiet" disabled=move || busy.get()
                on:click=move |_| editing.set(None)>"Cancel"</button>
            {(at != Editing::New).then(|| view! {
                <button type="button" class="btn quiet delete" disabled=move || busy.get() || ctx.saving()
                    on:click=delete>{icon("trash")}"Delete"</button>
            })}
        </div>
    }
}

/// Tries a pin that is saved as chosen: a test of other pins would say
/// nothing about these.
fn test(ctx: Ctx, on: Signal<bool>, output: AlarmOutput, says: &'static str) -> impl IntoView {
    view! {
        <Show when=move || on.get() && !ctx.pins_changed()>
            <div class="try">
                <button type="button" class="btn" disabled=move || ctx.saving()
                    on:click=move |_| act(AlarmAction::Test(output))>"Test"</button>
                <span class="hint">{says}</span>
            </div>
        </Show>
    }
}

#[component]
fn BuzzerForm(ctx: Ctx) -> impl IntoView {
    let on = Signal::derive(move || buzzer_info(ctx.ui).is_on());
    let kind = Memo::new(move |_| match ctx.draft.get().map(|d| d.wiring) {
        Some(Wiring::Buzzer(b)) => b,
        _ => BUZZER,
    });
    let set = Callback::new(move |b: Buzzer| {
        ctx.draft.update(|d| {
            if let Some(d) = d {
                d.wiring = Wiring::Buzzer(b);
            }
        });
    });
    let passive = Signal::derive(move || kind.get() == Buzzer::Tone);
    let level = Signal::derive(move || match kind.get() {
        Buzzer::Level(a) => a,
        Buzzer::Tone => Active::High,
    });
    view! {
        <div class="fields contact">
            <div class="field">
                <span>"Kind"</span>
                {segments(
                    "Kind",
                    &[("Active", false), ("Passive", true)],
                    passive,
                    Callback::new(move |passive| set.run(if passive { Buzzer::Tone } else { BUZZER })),
                )}
                <small>{move || if passive.get() {
                    "A bare piezo or speaker: the board makes the tone"
                } else {
                    "Beeps by itself when it gets power"
                }}</small>
            </div>
            <Show when=move || !passive.get()>
                <div class="field">
                    <span>"Beeps while its pin is"</span>
                    {segments(
                        "Beeps while its pin is",
                        &[("High", Active::High), ("Low", Active::Low)],
                        level,
                        Callback::new(move |a| set.run(Buzzer::Level(a))),
                    )}
                    <small>"If it beeps all the time, pick the other one"</small>
                </div>
            </Show>
        </div>
        <p class="hint">"Use a buzzer module with 3 pins, or a transistor: a pin can't power a loud buzzer by itself."</p>
        <Slots ctx=ctx />
        {test(ctx, on, AlarmOutput::Buzzer, "Beeps for a second.")}
        <Actions
            ctx=ctx
            on=on
            changed=Signal::derive(move || ctx.pins_changed())
            ready=Signal::derive(move || ctx.pins_ready())
            save=move |()| ctx.run(ctx.save_pins())
            note=RESTARTS
        />
    }
}

#[component]
fn OutForm(ctx: Ctx) -> impl IntoView {
    let on = Signal::derive(move || out_info(ctx.ui).is_on());
    let level = Signal::derive(move || match ctx.draft.get().map(|d| d.wiring) {
        Some(Wiring::AlarmOut(a)) => a,
        _ => OUT,
    });
    let set = Callback::new(move |a: Active| {
        ctx.draft.update(|d| {
            if let Some(d) = d {
                d.wiring = Wiring::AlarmOut(a);
            }
        });
    });
    view! {
        <div class="fields contact">
            <div class="field">
                <span>"Switches on while its pin is"</span>
                {segments(
                    "Switches on while its pin is",
                    &[("High", Active::High), ("Low", Active::Low)],
                    level,
                    set,
                )}
                <small>"If it is on without an alarm, pick the other one"</small>
            </div>
        </div>
        <p class="hint">"Use a relay module or a transistor: a pin can't drive a relay's coil. While the board starts, and without fresh readings, the output is off."</p>
        <Slots ctx=ctx />
        {test(ctx, on, AlarmOutput::Out, "Switches it on for a second.")}
        <Actions
            ctx=ctx
            on=on
            changed=Signal::derive(move || ctx.pins_changed())
            ready=Signal::derive(move || ctx.pins_ready())
            save=move |()| ctx.run(ctx.save_pins())
            note=RESTARTS
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(s: &str) -> Rule {
        Rule::parse(s).unwrap()
    }

    #[test]
    fn rules_read_as_sentences() {
        let said = |s| (title(&rule(s).trigger), does(&rule(s)));
        assert_eq!(
            said("soc<10,once"),
            (
                "Charge below 10 %".into(),
                "After 5 seconds: beeps three times".into()
            )
        );
        assert_eq!(
            said("cell>3600,0s,repeat,out"),
            (
                "Highest cell above 3.60 V".into(),
                "Beeps until it ends, switches the output".into()
            )
        );
        assert_eq!(said("cell<2955").0, "Lowest cell below 2.955 V");
        assert_eq!(
            said("temp>455,60s,out").0,
            "Highest temperature above 45.5 °C"
        );
        assert_eq!(said("temp<-50").0, "Lowest temperature below -5 °C");
        assert_eq!(said("discharge>80000").0, "Discharging current above 80 A");
        assert_eq!(said("voltage<42500").0, "Pack voltage below 42.5 V");
        assert_eq!(said("delta>50").0, "Difference between cells above 50 mV");
        assert_eq!(
            said("no-data,out"),
            (
                "No data from the BMS".into(),
                "After 1 minute: switches the output".into()
            )
        );
        assert_eq!(said("fault").1, "Only shows here");
        assert_eq!(said("fault,120s").1, "After 2 minutes: only shows here");
    }

    #[test]
    fn typed_numbers_are_in_the_reading_s_unit() {
        assert_eq!(typed(Metric::Cell, "3.6"), Some(3600));
        assert_eq!(typed(Metric::Cell, " 3,455 "), Some(3455));
        assert_eq!(typed(Metric::Temperature, "-5"), Some(-50));
        assert_eq!(typed(Metric::Charge, "0.5"), Some(500));
        assert_eq!(typed(Metric::Soc, "101"), None);
        assert_eq!(typed(Metric::Soc, ""), None);
        assert_eq!(typed(Metric::Soc, "NaN"), None);
        assert_eq!(typed(Metric::Voltage, "1e99"), None);
        for m in Metric::ALL {
            for v in [*m.range().start(), 1, 3655, *m.range().end()] {
                if m.range().contains(&v) {
                    assert_eq!(typed(m, &number(m, v)), Some(v), "{m:?} {v}");
                }
            }
        }
    }

    #[test]
    fn a_form_gives_back_the_rule_it_was_made_from() {
        for s in [
            "soc<10,once",
            "cell>3600,3400,0s,repeat,out",
            "temp>400,350,30s,out",
            "fault,repeat",
            "no-data,600s,out",
        ] {
            assert_eq!(Form::of(&rule(s)).rule(), Ok(rule(s)), "{s}");
        }
        // The usual end isn't written into the field.
        assert_eq!(Form::of(&rule("soc<10")).clear, "");
        assert_eq!(Form::of(&rule("soc<10,30")).clear, "30");
    }

    #[test]
    fn a_form_says_which_field_is_wrong() {
        let form = Form::fresh(true);
        assert_eq!(form.rule(), Ok(rule("soc<20,repeat")));
        assert_eq!(Form::fresh(false).rule(), Ok(rule("soc<20")));
        let with = |f: &dyn Fn(&mut Form)| {
            let mut form = form.clone();
            f(&mut form);
            form.rule()
        };
        assert!(matches!(with(&|f| f.at = "120".into()), Err(Wrong::At(_))));
        assert!(matches!(with(&|f| f.at.clear()), Err(Wrong::At(_))));
        // Below 20 % can't end below 20 %.
        assert!(matches!(
            with(&|f| f.clear = "15".into()),
            Err(Wrong::Clear(_))
        ));
        assert!(matches!(
            with(&|f| f.clear = "x".into()),
            Err(Wrong::Clear(_))
        ));
        assert!(matches!(
            with(&|f| f.secs = "601".into()),
            Err(Wrong::Secs(_))
        ));
        assert!(matches!(
            with(&|f| f.secs = "1.5".into()),
            Err(Wrong::Secs(_))
        ));
        assert_eq!(with(&|f| f.clear = "20".into()).map(|r| r.trigger), {
            let mut l = Limit::new(Metric::Soc, Side::Below, 20);
            l.clear = 20;
            Ok(Trigger::Limit(l))
        });
    }

    #[test]
    fn watching_something_else_starts_its_limit_over() {
        let mut form = Form::fresh(true);
        form.watch(Watch::Reading(Metric::Temperature));
        assert_eq!((form.side, form.at.as_str()), (Side::Above, ""));
        assert!(matches!(form.rule(), Err(Wrong::At(_))));
        form.watch(Watch::NoData);
        assert_eq!(form.rule(), Ok(rule("no-data,60s,repeat")));
        form.watch(Watch::Fault);
        assert_eq!(form.rule(), Ok(rule("fault,0s,repeat")));
    }

    #[test]
    fn says_which_pin_a_rule_still_needs() {
        let r = rule("soc<10,repeat,out");
        assert_eq!(missing(&r, true, true), None);
        assert_eq!(missing(&r, false, true), Some("No buzzer set up yet"));
        assert_eq!(missing(&r, true, false), Some("No output set up yet"));
        assert!(missing(&r, false, false).is_some());
        assert_eq!(missing(&rule("soc<10"), false, false), None);
    }
}
