//! Building blocks of the web analytics pages: the range bar, filters,
//! breakdown tables, stat tiles and sparklines.
//!
//! Everything is a link or a GET form over the URL's parameters (see
//! [`crate::query`]), so the pages need no JavaScript and every view has a URL.

use topcoat::{
    Result,
    context::Cx,
    router::error::see_other,
    view::{Child, View, attributes, class, component, view},
};

use crate::{
    components::{
        button::{ButtonSize, ButtonVariant, button, button_variants},
        input::input,
        table::{table, table_body, table_cell, table_head, table_header, table_row},
    },
    query::{DashQuery, FILTER_FIELDS, FILTER_OPS, Params, humanize_filter},
};

pub mod traffic;

/// Preset ranges: `(value, label)`. The API's default is 30 days.
pub const RANGES: [(&str, &str); 4] = [
    ("7d", "7 days"),
    ("30d", "30 days"),
    ("90d", "90 days"),
    ("12m", "12 months"),
];

pub const SELECT: &str = "h-9 rounded-md border border-input bg-transparent px-3 text-sm";

/// Parameters of the "Add filter" form, folded into `filter` by [`fold_filter`].
const ADD_FIELD: &str = "add_field";
const ADD_OP: &str = "add_op";
const ADD_VALUE: &str = "add_value";

/// When the "Add filter" form was submitted, redirect to the same page with
/// its fields folded into one `filter=field:op:value` parameter. Call it at
/// the top of a page that shows [`filter_bar`].
pub fn fold_filter(params: &Params, path: &str) -> Result<()> {
    if !params.has(ADD_FIELD) && !params.has(ADD_OP) && !params.has(ADD_VALUE) {
        return Ok(());
    }
    let mut next = params.without(ADD_FIELD).without(ADD_OP).without(ADD_VALUE);
    let field = params.get(ADD_FIELD).unwrap_or("url");
    let op = params.get(ADD_OP).unwrap_or("eq");
    if let Some(value) = params
        .get(ADD_VALUE)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        next = next.plus("filter", &format!("{field}:{op}:{value}"));
    }
    Err(see_other(next.href(path)).into())
}

/// Range tabs, a custom date range and the period comparison toggle.
#[component]
pub async fn range_bar(cx: &Cx, params: Params, path: String) -> Result<impl View> {
    let q = DashQuery::from_params(&params);
    let active = if q.is_custom_range() {
        String::new()
    } else {
        q.range.clone().unwrap_or_else(|| "30d".into())
    };
    let compare_href = if q.compare {
        params.without("compare")
    } else {
        params.with("compare", "1")
    }
    .href(&path);
    let keep: Params = params.without("range").without("from").without("to");
    Ok(view! {
        <div class="flex flex-wrap items-center gap-2">
            <nav
                class="inline-flex rounded-md border border-border p-0.5"
                aria-label="Time range"
            >
                for (value, label) in RANGES {
                    <a
                        href=(params.without("from").without("to").with("range", value).href(&path))
                        class="rounded px-2.5 py-1 text-sm text-muted-foreground hover:text-foreground aria-[current=page]:bg-muted aria-[current=page]:text-foreground"
                        if value == active.as_str() {
                            aria-current="page"
                        }
                    >
                        (label)
                    </a>
                }
            </nav>
            <details class="relative">
                <summary
                    class=(class!(
                        button_variants(ButtonVariant::Outline, ButtonSize::Sm),
                        "cursor-pointer list-none"
                    ))
                >
                    if q.is_custom_range() {
                        (q.from.clone().unwrap_or_default())
                        " to "
                        (q.to.clone().unwrap_or_default())
                    } else {
                        "Custom range"
                    }
                </summary>
                <form
                    method="get"
                    class="absolute z-10 mt-2 grid gap-3 rounded-md border border-border bg-popover p-3 shadow-sm"
                    aria-label="Custom range"
                >
                    hidden_params(params: keep)
                    <label class="grid gap-1 text-sm">
                        <span class="text-muted-foreground">"From"</span>
                        input(
                            attrs: attributes! {
                                type="date" name="from" required=(true)
                                value=(q.from.clone().unwrap_or_default())
                            }
                        )
                    </label>
                    <label class="grid gap-1 text-sm">
                        <span class="text-muted-foreground">"To"</span>
                        input(
                            attrs: attributes! {
                                type="date" name="to" required=(true)
                                value=(q.to.clone().unwrap_or_default())
                            }
                        )
                    </label>
                    button(size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Apply")
                </form>
            </details>
            <a
                href=(compare_href)
                class=(button_variants(
                    if q.compare { ButtonVariant::Secondary } else { ButtonVariant::Outline },
                    ButtonSize::Sm,
                ))
                aria-pressed=(if q.compare { "true" } else { "false" })
            >
                "Compare to previous period"
            </a>
        </div>
    })
}

/// Hidden inputs that carry `params` through a GET form.
#[component]
pub async fn hidden_params(cx: &Cx, params: Params) -> Result<impl View> {
    Ok(view! {
        for (k, v) in params.pairs() {
            <input type="hidden" name=(k) value=(v)>
        }
    })
}

/// The active filters, each removable, and a form to add one.
#[component]
pub async fn filter_bar(cx: &Cx, params: Params, path: String) -> Result<impl View> {
    let filters = params.all("filter");
    Ok(view! {
        <div class="mb-6 flex flex-wrap items-center gap-2">
            if !filters.is_empty() {
                <ul class="flex flex-wrap gap-2" aria-label="Active filters">
                    for f in &filters {
                        <li
                            class="inline-flex items-center gap-1 rounded-full border border-border py-0.5 pr-1 pl-3 text-sm"
                        >
                            (humanize_filter(f))
                            <a
                                href=(params.minus("filter", f).href(&path))
                                class="rounded-full px-1.5 text-muted-foreground hover:bg-muted hover:text-foreground"
                                aria-label=(format!("Remove filter: {}", humanize_filter(f)))
                            >
                                "×"
                            </a>
                        </li>
                    }
                </ul>
            }
            <details>
                <summary
                    class=(class!(
                        button_variants(ButtonVariant::Outline, ButtonSize::Sm),
                        "cursor-pointer list-none"
                    ))
                >
                    "Add filter"
                </summary>
                <form
                    method="get"
                    class="mt-2 flex flex-wrap items-end gap-2"
                    aria-label="Add filter"
                >
                    hidden_params(params: params.clone())
                    <label class="grid gap-1 text-sm">
                        <span class="text-muted-foreground">"Field"</span>
                        <select name=(ADD_FIELD) class=(SELECT)>
                            for (value, label) in FILTER_FIELDS {
                                <option value=(value)>(label)</option>
                            }
                        </select>
                    </label>
                    <label class="grid gap-1 text-sm">
                        <span class="text-muted-foreground">"Operator"</span>
                        <select name=(ADD_OP) class=(SELECT)>
                            for (value, label) in FILTER_OPS {
                                <option value=(value)>(label)</option>
                            }
                        </select>
                    </label>
                    <label class="grid gap-1 text-sm">
                        <span class="text-muted-foreground">"Value"</span>
                        input(attrs: attributes! { name=(ADD_VALUE) required=(true) })
                    </label>
                    button(attrs: attributes! { type="submit" }, "Apply")
                </form>
            </details>
        </div>
    })
}

/// One row of a breakdown table.
#[derive(Clone, Debug)]
pub struct Row {
    pub value: String,
    pub count: u64,
    /// Share of the total, 0 to 100.
    pub pct: f64,
    /// Extra column, e.g. a bounce rate, already formatted.
    pub extra: Option<String>,
    pub spark: Option<Vec<f64>>,
}

/// A top-N table. When `field` is set, each value links to the same view
/// filtered to it.
#[component]
pub async fn breakdown(
    cx: &Cx,
    rows: Vec<Row>,
    value_header: String,
    count_header: String,
    #[default] extra_header: Option<String>,
    #[default] field: Option<String>,
    params: Params,
    path: String,
    empty: String,
) -> Result<impl View> {
    let sparks = rows.iter().any(|r| r.spark.is_some());
    Ok(view! {
        if rows.is_empty() {
            <p class="px-6 text-sm text-muted-foreground">(&empty)</p>
        } else {
            table(
                table_header(
                    table_row(
                        table_head(attrs: attributes! { class="pl-6" }, (&value_header))
                        if sparks {
                            table_head(<span class="sr-only">"Trend"</span>)
                        }
                        table_head(attrs: attributes! { class="text-right" }, (&count_header))
                        if let Some(h) = &extra_header {
                            table_head(attrs: attributes! { class="text-right" }, (h))
                        }
                        table_head(attrs: attributes! { class="pr-6 text-right" }, "Share")
                    )
                )
                table_body(
                    for r in &rows {
                        table_row(
                            table_cell(
                                attrs: attributes! { class="relative max-w-64 pl-6" },
                                <span
                                    class="absolute inset-y-1 left-0 rounded-r bg-muted"
                                    style=(format!("width: {:.1}%", r.pct.clamp(0.0, 100.0)))
                                    aria-hidden="true"
                                ></span>
                                <span class="relative block truncate" title=(&r.value)>
                                    match &field {
                                        Some(field) => {
                                            <a
                                                class="underline-offset-4 hover:underline"
                                                href=(params
                                                    .plus("filter", &format!("{field}:eq:{}", r.value))
                                                    .href(&path))
                                            >
                                                (display(&r.value))
                                            </a>
                                        }
                                        None => {
                                            (display(&r.value))
                                        }
                                    }
                                </span>
                            )
                            if sparks {
                                table_cell(
                                    match &r.spark {
                                        Some(points) => {
                                            sparkline(points: points.clone())
                                        }
                                        None => {

                                        }
                                    }
                                )
                            }
                            table_cell(
                                attrs: attributes! { class="text-right tabular-nums" },
                                (r.count)
                            )
                            if extra_header.is_some() {
                                table_cell(
                                    attrs: attributes! { class="text-right tabular-nums" },
                                    (r.extra.clone().unwrap_or_default())
                                )
                            }
                            table_cell(
                                attrs: attributes! { class="pr-6 text-right tabular-nums text-muted-foreground" },
                                (format!("{:.1}%", r.pct))
                            )
                        )
                    }
                )
            )
        }
    })
}

/// An empty value (direct traffic, unknown country) reads better as a dash.
fn display(v: &str) -> &str {
    if v.is_empty() { "(none)" } else { v }
}

/// A card whose tabs are links: `(label, href, active)`. `csv` adds a
/// download link for the active tab.
#[component]
pub async fn tabbed_card(
    cx: &Cx,
    title: String,
    tabs: Vec<(String, String, bool)>,
    #[default] csv: Option<String>,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    let heading = topcoat::view::element_id(cx);
    Ok(view! {
        <section
            class="flex flex-col gap-4 rounded-xl border border-border bg-card py-6 text-card-foreground shadow-sm"
            aria-labelledby=(&heading)
        >
            <div class="flex flex-wrap items-center gap-3 px-6">
                <h2 id=(&heading) class="font-semibold">(&title)</h2>
                if tabs.len() > 1 {
                    <nav class="flex gap-1 text-sm" aria-label=(format!("{title} views"))>
                        for (label, href, active) in &tabs {
                            <a
                                href=(href)
                                class="rounded px-2 py-0.5 text-muted-foreground hover:text-foreground aria-[current=page]:bg-muted aria-[current=page]:text-foreground"
                                if *active {
                                    aria-current="page"
                                }
                            >
                                (label)
                            </a>
                        }
                    </nav>
                }
                if let Some(csv) = &csv {
                    <a
                        href=(csv)
                        class="ml-auto text-sm text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                    >
                        "CSV"
                    </a>
                }
            </div>
            (child)
        </section>
    })
}

/// Change against the previous period.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Delta {
    Up(f64),
    Down(f64),
    Flat,
    New,
}

impl Delta {
    pub fn between(cur: u64, prev: u64) -> Option<Self> {
        if prev == 0 {
            return (cur > 0).then_some(Self::New);
        }
        let pct = (cur as f64 - prev as f64) / prev as f64 * 100.0;
        Some(if pct > 0.0 {
            Self::Up(pct)
        } else if pct < 0.0 {
            Self::Down(-pct)
        } else {
            Self::Flat
        })
    }

    /// `(shown, read aloud)`.
    fn text(self) -> (String, String) {
        match self {
            Self::Up(p) => (
                format!("▲ {p:.0}%"),
                format!("up {p:.0}% on the previous period"),
            ),
            Self::Down(p) => (
                format!("▼ {p:.0}%"),
                format!("down {p:.0}% on the previous period"),
            ),
            Self::Flat => ("–".into(), "unchanged from the previous period".into()),
            Self::New => ("new".into(), "none in the previous period".into()),
        }
    }
}

/// A headline number with an optional change badge.
#[component]
pub async fn stat(
    cx: &Cx,
    label: String,
    value: String,
    #[default] delta: Option<Delta>,
) -> Result<impl View> {
    let text = delta.map(Delta::text);
    let tone = match delta {
        Some(Delta::Up(_)) => "text-emerald-700 dark:text-emerald-400",
        Some(Delta::Down(_)) => "text-red-700 dark:text-red-400",
        _ => "text-muted-foreground",
    };
    Ok(view! {
        <div>
            <p class="text-sm text-muted-foreground">(&label)</p>
            <p class="mt-1 flex items-baseline gap-2">
                <span class="text-2xl font-semibold tabular-nums">(&value)</span>
                if let Some((shown, spoken)) = &text {
                    <span class=(format!("text-xs font-medium {tone}"))>
                        <span aria-hidden="true">(shown)</span>
                        <span class="sr-only">(spoken)</span>
                    </span>
                }
            </p>
        </div>
    })
}

/// A small decorative trend line.
#[component]
pub async fn sparkline(cx: &Cx, points: Vec<f64>) -> Result<impl View> {
    let d = spark_path(&points, 64.0, 16.0);
    Ok(view! {
        if !d.is_empty() {
            <svg
                viewBox="0 0 64 16"
                class="h-4 w-16 text-muted-foreground"
                aria-hidden="true"
            >
                <path
                    d=(d)
                    fill="none"
                    stroke="currentColor"
                    stroke-width="1.5"
                    stroke-linejoin="round"
                    stroke-linecap="round"
                ></path>
            </svg>
        }
    })
}

/// SVG path for `points` scaled into `w`×`h`, or empty for fewer than two.
fn spark_path(points: &[f64], w: f64, h: f64) -> String {
    if points.len() < 2 {
        return String::new();
    }
    let max = points.iter().copied().fold(0.0f64, f64::max).max(1.0);
    let step = w / (points.len() - 1) as f64;
    let mut d = String::new();
    for (i, v) in points.iter().enumerate() {
        let x = i as f64 * step;
        let y = h - 1.0 - (v / max) * (h - 2.0);
        d.push_str(&format!("{}{x:.1},{y:.1}", if i == 0 { "M" } else { "L" }));
    }
    d
}

/// Average session length: `45s`, `2m`, `1m 05s`.
pub fn duration(secs: f64) -> String {
    let total = secs.round().max(0.0) as u64;
    let (m, s) = (total / 60, total % 60);
    match (m, s) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s:02}s"),
    }
}

/// `1234567` as `1,234,567`.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deltas() {
        assert_eq!(Delta::between(0, 0), None);
        assert_eq!(Delta::between(5, 0), Some(Delta::New));
        assert_eq!(Delta::between(15, 10), Some(Delta::Up(50.0)));
        assert_eq!(Delta::between(5, 10), Some(Delta::Down(50.0)));
        assert_eq!(Delta::between(10, 10), Some(Delta::Flat));
    }

    #[test]
    fn formats() {
        assert_eq!(duration(45.0), "45s");
        assert_eq!(duration(120.0), "2m");
        assert_eq!(duration(65.0), "1m 05s");
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn folds_filter_form() {
        let p = Params::parse("range=7d&add_field=country&add_op=eq&add_value=US");
        assert!(fold_filter(&p, "/x").is_err());
        assert!(fold_filter(&Params::parse("range=7d"), "/x").is_ok());
    }

    #[test]
    fn sparks() {
        assert_eq!(spark_path(&[1.0], 10.0, 10.0), "");
        assert_eq!(spark_path(&[0.0, 2.0], 10.0, 10.0), "M0.0,9.0L10.0,1.0");
    }
}
