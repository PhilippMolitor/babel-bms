//! The pack at a glance in the top bar: charge, power and how the power went
//! over the last two minutes. The bar stays in view, so a change made in a
//! tab further down shows its effect right there.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::Duration;

use bms_console::LinkState;
use bms_core::BatteryState;
use leptos::prelude::*;

use crate::firmware::{Index, default_release};
use crate::settings::Tab;
use crate::state::{Conn, Ui};
use crate::view::{icon, soc_tone};

/// How far back the graph reaches.
const SPAN_MS: f64 = 120_000.0;
/// The board sends a reading a second. After this long without one the
/// figures are old, so they go away, and the graph has a gap.
const FRESH_MS: f64 = 5_000.0;
/// The graph's size in pixels.
const W: f64 = 112.0;
const H: f64 = 24.0;
/// The least power the graph's height stands for, so that the noise of a
/// resting pack stays a flat line.
const MIN_WATTS: f64 = 20.0;

/// The pack's power, negative while it discharges.
fn watts(s: &BatteryState) -> f64 {
    f64::from(s.voltage_mv) * f64::from(s.current_ma) / 1e6
}

/// The power readings of the last [`SPAN_MS`], oldest first.
#[derive(Debug, Clone, Default)]
struct Trend(VecDeque<(f64, f64)>);

/// The graph as SVG paths.
#[derive(Debug, Clone, PartialEq)]
struct Graph {
    line: String,
    area: String,
    /// Where 0 W is, from the top.
    zero: f64,
}

impl Trend {
    fn push(&mut self, at: f64, watts: f64) {
        self.0.push_back((at, watts));
        while self.0.front().is_some_and(|&(t, _)| at - t > SPAN_MS) {
            self.0.pop_front();
        }
    }

    fn is_fresh(&self, now: f64) -> bool {
        self.0.back().is_some_and(|&(t, _)| now - t < FRESH_MS)
    }

    /// Draws the readings with the newest at the right edge: above the zero
    /// line while charging, below it while discharging.
    fn graph(&self) -> Option<Graph> {
        let &(end, _) = self.0.back()?;
        let powers = self.0.iter().map(|&(_, w)| w);
        let mut hi = powers.clone().fold(0.0, f64::max);
        let mut lo = powers.fold(0.0, f64::min);
        let missing = MIN_WATTS - (hi - lo);
        if missing > 0.0 {
            hi += missing / 2.0;
            lo -= missing / 2.0;
        }
        // Half a line's width inside, or the peaks are cut off.
        let y = |w: f64| 1.0 + (hi - w) / (hi - lo) * (H - 2.0);
        let zero = y(0.0);
        let (mut line, mut area) = (String::new(), String::new());
        let mut last = None::<(f64, f64)>;
        for &(t, w) in &self.0 {
            let x = W - (end - t) / SPAN_MS * W;
            // Writing to a string can't fail.
            match last {
                Some((before, _)) if t - before < FRESH_MS => {
                    let _ = write!(line, "L{x:.1} {:.1}", y(w));
                    let _ = write!(area, "L{x:.1} {:.1}", y(w));
                }
                _ => {
                    if let Some((_, x)) = last {
                        let _ = write!(area, "L{x:.1} {zero:.1}Z");
                    }
                    let _ = write!(line, "M{x:.1} {:.1}", y(w));
                    let _ = write!(area, "M{x:.1} {zero:.1}L{x:.1} {:.1}", y(w));
                }
            }
            last = Some((t, x));
        }
        let (_, x) = last?;
        let _ = write!(area, "L{x:.1} {zero:.1}Z");
        Some(Graph { line, area, zero })
    }
}

/// The figures next to the graph: `769 W out`.
fn power_label(s: &BatteryState) -> String {
    let way = if s.is_charging() {
        " in"
    } else if s.is_discharging() {
        " out"
    } else {
        ""
    };
    format!("{:.0} W{way}", watts(s).abs())
}

fn now() -> f64 {
    js_sys::Date::now()
}

/// Charge and power of the connected pack, as a link to the battery card.
/// Shows nothing rather than old figures.
#[component]
pub(crate) fn PackGlance(ui: Ui) -> impl IntoView {
    let trend = RwSignal::new(Trend::default());
    Effect::new(move || {
        ui.data.with(|d| match d {
            Some(s) => trend.update(|t| t.push(now(), watts(s))),
            // Another board or another pack.
            None => trend.set(Trend::default()),
        });
    });
    // Nothing arrives to say that readings stopped.
    let clock = RwSignal::new(now());
    if let Ok(tick) = set_interval_with_handle(move || clock.set(now()), Duration::from_secs(1)) {
        on_cleanup(move || tick.clear());
    }
    let live = Memo::new(move |_| {
        let linked = ui
            .status
            .with(|s| s.as_ref().is_some_and(|s| s.state == LinkState::Connected));
        linked && trend.with(|t| t.is_fresh(clock.get()))
    });
    view! {
        <Show when=move || live.get()>
            {move || ui.data.get().map(|s| {
                let power = power_label(&s);
                let fault = s.faults.any();
                let label = format!(
                    "Battery {} %, {power}{}. Go to the battery",
                    s.soc_percent,
                    if fault { ", protection active" } else { "" },
                );
                view! {
                    <a class="glance" href="#battery" aria-label=label title="Power over the last 2 minutes">
                        {fault.then(|| view! { <span class="glance-fault">{icon("alert")}</span> })}
                        <b class=format!("num {}", soc_tone(s.soc_percent).class())>{s.soc_percent}" %"</b>
                        {trend.with(Trend::graph).map(|g| view! {
                            <svg class="glance-graph" width=W height=H viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" aria-hidden="true">
                                <path class="area" d=g.area />
                                <path class="zero" d=format!("M0 {0:.1}H{W}", g.zero) />
                                <path class="line" d=g.line />
                            </svg>
                        })}
                        <span class="glance-power num">{power}</span>
                    </a>
                }
            })}
        </Show>
    }
}

/// `v1.2.3` as numbers. What `git describe` adds after a dash is left out.
fn version(tag: &str) -> Option<[u32; 3]> {
    let core = tag.strip_prefix('v')?.split('-').next()?;
    let mut parts = core.split('.').map(|p| p.parse().ok());
    let v = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(v)
}

/// Whether `release` is newer than what `board` runs. Builds without a
/// version count as up to date: whoever made one knows.
fn is_update(release: &str, board: &str) -> bool {
    version(release)
        .zip(version(board))
        .is_some_and(|(r, b)| r > b)
}

/// Leads to the Firmware tab when there is a newer release.
#[component]
pub(crate) fn UpdateLink(ui: Ui, index: RwSignal<Option<Result<Index, String>>>) -> impl IntoView {
    let update = Memo::new(move |_| {
        let Conn::Connected { version, .. } = ui.conn.get() else {
            return None;
        };
        index.with(|i| {
            let release = default_release(&i.as_ref()?.as_ref().ok()?.releases)?;
            is_update(&release.tag, &version).then(|| release.tag.clone())
        })
    });
    view! {
        {move || update.get().map(|tag| view! {
            <a class="update" href="#settings" on:click=move |_| ui.tab.set(Tab::Firmware)>
                {icon("download")}"Update to " {tag}
            </a>
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trend(readings: &[(f64, f64)]) -> Trend {
        let mut t = Trend::default();
        for &(at, w) in readings {
            t.push(at, w);
        }
        t
    }

    #[test]
    fn keeps_two_minutes() {
        let t = trend(&[(0.0, 1.0), (1_000.0, 2.0), (SPAN_MS + 500.0, 3.0)]);
        assert_eq!(t.0.len(), 2);
    }

    #[test]
    fn old_readings_are_not_live() {
        let t = trend(&[(1_000.0, 5.0)]);
        assert!(t.is_fresh(2_000.0));
        assert!(!t.is_fresh(1_000.0 + FRESH_MS));
        assert!(!Trend::default().is_fresh(0.0));
    }

    #[test]
    fn draws_charging_up_and_discharging_down() {
        // 100 W in, then 100 W out: 0 W is in the middle.
        let g = trend(&[(0.0, 100.0), (1_000.0, -100.0)]).graph().unwrap();
        assert_eq!(g.zero, H / 2.0);
        assert_eq!(g.line, "M111.1 1.0L112.0 23.0");
        assert_eq!(g.area, "M111.1 12.0L111.1 1.0L112.0 23.0L112.0 12.0Z");
        // Only discharging: 0 W is at the top.
        let g = trend(&[(0.0, -500.0)]).graph().unwrap();
        assert_eq!(g.zero, 1.0);
        assert_eq!(Trend::default().graph(), None);
    }

    #[test]
    fn a_resting_pack_is_a_flat_line() {
        let g = trend(&[(0.0, 0.0), (1_000.0, 0.5)]).graph().unwrap();
        assert_eq!(g.line, "M111.1 12.3L112.0 11.7");
    }

    #[test]
    fn missing_readings_leave_a_gap() {
        let g = trend(&[(0.0, -50.0), (60_000.0, -50.0), (61_000.0, -50.0)])
            .graph()
            .unwrap();
        assert_eq!(g.line.matches('M').count(), 2);
        assert_eq!(g.area.matches('Z').count(), 2);
    }

    #[test]
    fn says_which_way_the_power_goes() {
        let pack = |ma| BatteryState {
            voltage_mv: 50_000,
            current_ma: ma,
            ..BatteryState::default()
        };
        assert_eq!(power_label(&pack(-10_000)), "500 W out");
        assert_eq!(power_label(&pack(10_000)), "500 W in");
        assert_eq!(power_label(&pack(0)), "0 W");
    }

    #[test]
    fn offers_only_newer_releases() {
        assert!(is_update("v0.0.14", "v0.0.13"));
        assert!(is_update("v0.1.0", "v0.0.99"));
        assert!(!is_update("v0.0.13", "v0.0.13"));
        // Built after v0.0.13.
        assert!(!is_update("v0.0.13", "v0.0.13-4-gabc1234"));
        assert!(!is_update("v0.0.12", "v0.0.13"));
        assert!(!is_update("v0.0.14", "dev"));
        assert!(!is_update("v0.0.14", "v0.0"));
    }
}
