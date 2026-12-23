//! A number typed into a form: checked against its range, with the reason
//! next to it when it doesn't fit.

use leptos::prelude::*;

/// The number in `text`, or what to type instead.
fn parse(text: &str, min: u8, max: u8) -> Result<u8, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|v| (min..=max).contains(v))
        .ok_or_else(|| format!("Enter a whole number from {min} to {max}."))
}

/// A number from `min` to `max`. What doesn't fit stays in the field, isn't
/// passed on, and clears `valid`, which the form's button should wait for.
#[component]
pub(crate) fn NumberField(
    label: &'static str,
    #[prop(into)] hint: Signal<String>,
    min: u8,
    max: u8,
    #[prop(into)] value: Signal<u8>,
    #[prop(into)] set: Callback<u8>,
    valid: RwSignal<bool>,
) -> impl IntoView {
    let text = RwSignal::new(String::new());
    let value = Memo::new(move |_| value.get());
    // Also when the board or another field changes it.
    Effect::new(move || {
        text.set(value.get().to_string());
        valid.set(true);
    });
    let error = move || parse(&text.get(), min, max).err();
    view! {
        <label class="field">
            <span>{label}</span>
            <input
                type="number"
                class="num"
                min=min.to_string()
                max=max.to_string()
                aria-invalid=move || (!valid.get()).to_string()
                prop:value=move || text.get()
                on:change=move |ev| {
                    let typed = event_target_value(&ev);
                    let parsed = parse(&typed, min, max);
                    valid.set(parsed.is_ok());
                    text.set(typed);
                    if let Ok(v) = parsed {
                        set.run(v);
                    }
                }
            />
            {move || match error().filter(|_| !valid.get()) {
                Some(e) => view! { <small class="field-error" role="alert">{e}</small> }.into_any(),
                None => view! { <small>{hint.get()}</small> }.into_any(),
            }}
        </label>
    }
}

/// `56.4` as 564: a voltage or current with one decimal, as the board keeps
/// it, or what to type instead. Also takes a comma.
fn parse_tenths(text: &str, max: u16) -> Result<u16, String> {
    text.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .map(|v| (v * 10.0).round())
        .filter(|v| (1.0..=f64::from(max)).contains(v))
        .map(|v| v as u16)
        .ok_or_else(|| format!("Enter a number up to {}.", max / 10))
}

fn tenths(v: u16) -> String {
    match (v / 10, v % 10) {
        (0, 0) => String::new(),
        (whole, 0) => whole.to_string(),
        (whole, tenth) => format!("{whole}.{tenth}"),
    }
}

/// A voltage or current the user has to know, in tenths. It starts empty (0)
/// and is passed on only when it fits; a wrong or cleared entry passes on 0.
#[component]
pub(crate) fn TenthsField(
    label: &'static str,
    #[prop(into)] hint: Signal<String>,
    max: u16,
    #[prop(into)] value: Signal<u16>,
    #[prop(into)] set: Callback<u16>,
) -> impl IntoView {
    let text = RwSignal::new(String::new());
    let wrong = RwSignal::new(None::<String>);
    let value = Memo::new(move |_| value.get());
    Effect::new(move || {
        let v = value.get();
        // A wrong entry stays to be corrected.
        if v != 0 || wrong.with_untracked(Option::is_none) {
            text.set(tenths(v));
            wrong.set(None);
        }
    });
    view! {
        <label class="field">
            <span>{label}</span>
            <input
                type="text"
                inputmode="decimal"
                class="num"
                aria-invalid=move || wrong.with(Option::is_some).to_string()
                prop:value=move || text.get()
                on:change=move |ev| {
                    let typed = event_target_value(&ev);
                    let parsed = parse_tenths(&typed, max);
                    wrong.set(parsed.clone().err().filter(|_| !typed.trim().is_empty()));
                    text.set(typed);
                    set.run(parsed.unwrap_or(0));
                }
            />
            {move || match wrong.get() {
                Some(e) => view! { <small class="field-error" role="alert">{e}</small> }.into_any(),
                None => view! { <small>{hint.get()}</small> }.into_any(),
            }}
        </label>
    }
}

/// The number typed into an optional field, brought to at most `max`; the
/// field shows what became of it. Empty means "automatic".
pub(crate) fn typed_up_to(ev: &leptos::ev::Event, max: u8) -> Option<u8> {
    let v = up_to(&event_target_value(ev), max);
    let input: web_sys::HtmlInputElement = event_target(ev);
    input.set_value(&v.map(|v| v.to_string()).unwrap_or_default());
    v
}

fn up_to(text: &str, max: u8) -> Option<u8> {
    let v: f64 = text.trim().parse().ok()?;
    Some(v.clamp(0.0, f64::from(max)) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_is_out_of_range() {
        assert_eq!(parse("10", 0, 254), Ok(10));
        assert_eq!(parse(" 254 ", 0, 254), Ok(254));
        for bad in ["255", "999", "-1", "1.5", ""] {
            assert_eq!(
                parse(bad, 0, 254),
                Err("Enter a whole number from 0 to 254.".into()),
                "{bad}"
            );
        }
    }

    #[test]
    fn reads_tenths() {
        assert_eq!(parse_tenths("56.4", 1440), Ok(564));
        assert_eq!(parse_tenths(" 56,4 ", 1440), Ok(564));
        assert_eq!(parse_tenths("144", 1440), Ok(1440));
        for bad in ["144.1", "0", "-5", "", "NaN", "inf", "56 V"] {
            assert_eq!(
                parse_tenths(bad, 1440),
                Err("Enter a number up to 144.".into()),
                "{bad}"
            );
        }
        assert_eq!(tenths(564), "56.4");
        assert_eq!(tenths(560), "56");
        assert_eq!(tenths(0), "");
    }

    #[test]
    fn brings_optional_numbers_into_range() {
        assert_eq!(up_to("82", 255), Some(82));
        assert_eq!(up_to("300", 255), Some(255));
        assert_eq!(up_to("-4", 255), Some(0));
        assert_eq!(up_to("", 255), None);
    }
}
