//! Server-rendered SVG time-series charts.
//!
//! Charts render on the server so they work without JavaScript. Each chart is
//! wrapped in `<stoma-chart>`, a web component built with UI SDK (source in
//! `web/`, bundled into `assets/stoma-chart.js`) that adds a keyboard- and
//! pointer-driven readout. Its data is in `data-*` attributes on the marks:
//! `data-x` numbers the distinct timestamps, `data-time` and `data-value` are
//! the readout text.

use chrono::{DateTime, Utc};
use topcoat::{
    Result,
    asset::asset,
    context::Cx,
    view::{View, component, view},
};

const W: f64 = 800.0;
const H: f64 = 260.0;
const LEFT: f64 = 56.0;
const RIGHT: f64 = 12.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 28.0;
/// Series beyond this many are dropped; the legend says so.
pub const MAX_SERIES: usize = 8;

#[derive(Debug, Clone)]
pub struct Series {
    pub label: String,
    pub points: Vec<(DateTime<Utc>, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Line,
    Bar,
}

/// Round `raw` up to 1, 2, 2.5 or 5 times a power of ten.
fn nice_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let mag = 10f64.powf(raw.log10().floor());
    let n = raw / mag;
    let nice = if n <= 1.0 {
        1.0
    } else if n <= 2.0 {
        2.0
    } else if n <= 2.5 {
        2.5
    } else if n <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * mag
}

/// Short human number: 950, 1.2k, 3.4M, 0.25.
pub fn compact(v: f64) -> String {
    let a = v.abs();
    let (n, suffix) = if a >= 1e9 {
        (v / 1e9, "B")
    } else if a >= 1e6 {
        (v / 1e6, "M")
    } else if a >= 1e4 {
        (v / 1e3, "k")
    } else {
        (v, "")
    };
    let s = if n.fract() == 0.0 || n.abs() >= 100.0 {
        format!("{n:.0}")
    } else if n.abs() >= 1.0 {
        format!("{n:.1}")
    } else {
        format!("{n:.3}")
    };
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    };
    format!("{s}{suffix}")
}

/// An axis label in UTC, and the `data-fmt` the chart element uses to
/// rewrite it in the viewer's time zone.
fn time_label(t: DateTime<Utc>, span_secs: i64) -> (String, &'static str) {
    if span_secs <= 2 * 86_400 {
        (t.format("%H:%M").to_string(), "time")
    } else if span_secs <= 400 * 86_400 {
        (t.format("%b %-d").to_string(), "day")
    } else {
        (t.format("%Y-%m").to_string(), "month")
    }
}

struct Mark {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    /// Index of this mark's timestamp among all distinct timestamps.
    slot: usize,
    /// Epoch seconds, for the viewer's local time.
    ts: i64,
    time: String,
    value: String,
}

struct Layout {
    y_ticks: Vec<(f64, String)>,
    /// Position, UTC label, epoch seconds and local format.
    x_ticks: Vec<(f64, String, i64, &'static str)>,
    lines: Vec<(usize, String, Vec<Mark>)>,
    /// Number of distinct timestamps.
    slots: usize,
}

fn layout(series: &[Series], kind: Kind) -> Option<Layout> {
    let all = series.iter().flat_map(|s| s.points.iter());
    let (mut t0, mut t1) = (i64::MAX, i64::MIN);
    let (mut v0, mut v1) = (f64::INFINITY, f64::NEG_INFINITY);
    for (t, v) in all {
        t0 = t0.min(t.timestamp());
        t1 = t1.max(t.timestamp());
        v0 = v0.min(*v);
        v1 = v1.max(*v);
    }
    if t0 > t1 {
        return None;
    }
    // Bars and most metrics read best from zero.
    if v0 > 0.0 {
        v0 = 0.0;
    }
    if v1 < 0.0 {
        v1 = 0.0;
    }
    if v1 == v0 {
        v1 = v0 + 1.0;
    }
    let step = nice_step((v1 - v0) / 4.0);
    let lo = (v0 / step).floor() * step;
    let hi = (v1 / step).ceil() * step;

    // Distinct timestamps, for bar width and the x scale's padding.
    let mut times: Vec<i64> = series
        .iter()
        .flat_map(|s| s.points.iter().map(|(t, _)| t.timestamp()))
        .collect();
    times.sort_unstable();
    times.dedup();
    let slot = times
        .windows(2)
        .map(|w| w[1] - w[0])
        .min()
        .unwrap_or(1)
        .max(1);
    let (start, end) = match kind {
        Kind::Bar => (t0 - slot / 2, t1 + slot - slot / 2),
        Kind::Line if t0 == t1 => (t0 - 1, t1 + 1),
        Kind::Line => (t0, t1),
    };
    let span = (end - start).max(1) as f64;
    let plot_w = W - LEFT - RIGHT;
    let plot_h = H - TOP - BOTTOM;
    let x = |t: i64| LEFT + (t - start) as f64 / span * plot_w;
    let y = |v: f64| TOP + (hi - v) / (hi - lo) * plot_h;

    let mut y_ticks = Vec::new();
    let mut v = lo;
    while v <= hi + step / 2.0 {
        y_ticks.push((y(v), compact(v)));
        v += step;
    }
    let x_ticks = (0..5)
        .map(|i| {
            let t = start + ((end - start) as f64 * (i as f64 + 0.5) / 5.0) as i64;
            let dt = DateTime::<Utc>::from_timestamp(t, 0).unwrap_or_default();
            let (label, fmt) = time_label(dt, end - start);
            (x(t), label, t, fmt)
        })
        .collect();

    let n = series.len().max(1) as f64;
    let bar_w = (slot as f64 / span * plot_w * 0.8 / n).max(1.0);
    let lines = series
        .iter()
        .take(MAX_SERIES)
        .enumerate()
        .map(|(i, s)| {
            let marks = s
                .points
                .iter()
                .map(|(t, v)| {
                    let cx = x(t.timestamp());
                    let slot = times.binary_search(&t.timestamp()).unwrap_or_default();
                    let time = t.format("%Y-%m-%d %H:%M UTC").to_string();
                    let value = if series.len() > 1 {
                        format!("{} {}", s.label, compact(*v))
                    } else {
                        compact(*v)
                    };
                    match kind {
                        Kind::Line => Mark {
                            x: cx,
                            y: y(*v),
                            w: 0.0,
                            h: 0.0,
                            slot,
                            ts: t.timestamp(),
                            time,
                            value,
                        },
                        Kind::Bar => {
                            let left = cx - bar_w * n / 2.0 + bar_w * i as f64;
                            let (top, bottom) = (y(v.max(0.0)), y(v.min(0.0)));
                            Mark {
                                x: left,
                                y: top,
                                w: bar_w,
                                h: (bottom - top).max(0.5),
                                slot,
                                ts: t.timestamp(),
                                time,
                                value,
                            }
                        }
                    }
                })
                .collect();
            (i, s.label.clone(), marks)
        })
        .collect();
    Some(Layout {
        y_ticks,
        x_ticks,
        lines,
        slots: times.len(),
    })
}

fn path(marks: &[Mark]) -> String {
    let mut d = String::new();
    for (i, m) in marks.iter().enumerate() {
        d.push_str(if i == 0 { "M" } else { "L" });
        d.push_str(&format!("{:.1},{:.1}", m.x, m.y));
    }
    d
}

/// A time-series chart with axes, gridlines and (for several series) a legend.
#[component]
pub async fn chart(cx: &Cx, series: Vec<Series>, kind: Kind, label: String) -> Result<impl View> {
    let dropped = series.len().saturating_sub(MAX_SERIES);
    let legend: Vec<(usize, String)> = series
        .iter()
        .take(MAX_SERIES)
        .enumerate()
        .map(|(i, s)| (i, s.label.clone()))
        .collect();
    let laid = layout(&series, kind);
    let hint_id = topcoat::view::element_id(cx);
    Ok(view! {
        if let Some(l) = laid {
            <stoma-chart
                count=(l.slots)
                role="group"
                aria-roledescription="chart"
                aria-label=(&label)
                aria-describedby=(&hint_id)
                class="relative block rounded-md outline-offset-4 focus-visible:outline-2 focus-visible:outline-ring"
            >
                <p id=(&hint_id) class="sr-only">
                    "Use the left and right arrow keys to read values."
                </p>
                <svg
                    viewBox=(format!("0 0 {W} {H}"))
                    class="h-auto w-full overflow-visible text-muted-foreground"
                    aria-hidden="true"
                >
                    for (yy, text) in l.y_ticks {
                        <line
                            x1=(LEFT)
                            x2=(W - RIGHT)
                            y1=(format!("{yy:.1}"))
                            y2=(format!("{yy:.1}"))
                            class="stroke-border"
                            stroke-width="1"
                        ></line>
                        <text
                            x=(LEFT - 8.0)
                            y=(format!("{:.1}", yy + 4.0))
                            text-anchor="end"
                            class="fill-current text-[11px]"
                        >
                            (text)
                        </text>
                    }
                    for (xx, text, ts, fmt) in l.x_ticks {
                        <text
                            data-ts=(ts)
                            data-fmt=(fmt)
                            x=(format!("{xx:.1}"))
                            y=(H - 8.0)
                            text-anchor="middle"
                            class="fill-current text-[11px]"
                        >
                            (text)
                        </text>
                    }
                    for (i, name, marks) in l.lines {
                        <g data-series=(name) class=(series_class(i))>
                            if kind == Kind::Line {
                                <path
                                    d=(path(&marks))
                                    fill="none"
                                    stroke="currentColor"
                                    stroke-width="2"
                                    stroke-linejoin="round"
                                    stroke-linecap="round"
                                ></path>
                                for m in marks {
                                    <circle
                                        cx=(format!("{:.1}", m.x))
                                        cy=(format!("{:.1}", m.y))
                                        r="2.5"
                                        fill="currentColor"
                                        class="data-active:[r:5px]"
                                        data-x=(m.slot)
                                        data-ts=(m.ts)
                                        data-time=(m.time)
                                        data-value=(m.value)
                                    ></circle>
                                }
                            } else {
                                for m in marks {
                                    <rect
                                        x=(format!("{:.1}", m.x))
                                        y=(format!("{:.1}", m.y))
                                        width=(format!("{:.1}", m.w))
                                        height=(format!("{:.1}", m.h))
                                        rx="1.5"
                                        fill="currentColor"
                                        class="data-active:opacity-60"
                                        data-x=(m.slot)
                                        data-ts=(m.ts)
                                        data-time=(m.time)
                                        data-value=(m.value)
                                    ></rect>
                                }
                            }
                        </g>
                    }
                </svg>
                <stoma-chart-readout
                    aria-live="polite"
                    class="pointer-events-none absolute top-0 right-0 hidden rounded-md border border-border bg-card px-2 py-1 font-mono text-xs text-card-foreground data-active:block"
                ></stoma-chart-readout>
                if legend.len() > 1 || dropped > 0 {
                    <ul
                        class="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground"
                    >
                        for (i, name) in legend {
                            <li class="flex items-center gap-1.5">
                                <span
                                    class=(format!(
                                        "size-2.5 rounded-full bg-current {}",
                                        series_class(i),
                                    ))
                                ></span>
                                (name)
                            </li>
                        }
                        if dropped > 0 {
                            <li>
                                "+"
                                (dropped)
                                " more not shown"
                            </li>
                        }
                    </ul>
                }
            </stoma-chart>
        } else {
            <p class="py-10 text-center text-sm text-muted-foreground">
                "No data in this range."
            </p>
        }
    })
}

/// Text color class for the i-th series (the marks draw in `currentColor`).
fn series_class(i: usize) -> &'static str {
    // Literal class names so Tailwind finds them.
    const CLASSES: [&str; MAX_SERIES] = [
        "text-chart-1",
        "text-chart-2",
        "text-chart-3",
        "text-chart-4",
        "text-chart-5",
        "text-chart-6",
        "text-chart-7",
        "text-chart-8",
    ];
    CLASSES[i % MAX_SERIES]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_numbers() {
        assert_eq!(compact(0.0), "0");
        assert_eq!(compact(950.0), "950");
        assert_eq!(compact(12_345.0), "12.3k");
        assert_eq!(compact(3_400_000.0), "3.4M");
        assert_eq!(compact(0.25), "0.25");
        assert_eq!(compact(-1.5), "-1.5");
    }

    #[test]
    fn nice_steps() {
        assert_eq!(nice_step(0.7), 1.0);
        assert_eq!(nice_step(13.0), 20.0);
        assert_eq!(nice_step(240.0), 250.0);
        assert_eq!(nice_step(4100.0), 5000.0);
    }

    #[test]
    fn layout_spans_zero_and_all_points() {
        let t = |s: i64| DateTime::<Utc>::from_timestamp(1_796_112_000 + s, 0).unwrap();
        let s = vec![Series {
            label: "a".into(),
            points: vec![(t(0), 3.0), (t(60), 7.0), (t(120), 5.0)],
        }];
        let l = layout(&s, Kind::Line).unwrap();
        assert_eq!(l.y_ticks.first().unwrap().1, "0");
        assert_eq!(l.y_ticks.last().unwrap().1, "8");
        let marks = &l.lines[0].2;
        assert!((marks[0].x - LEFT).abs() < 1e-9);
        assert!((marks[2].x - (W - RIGHT)).abs() < 1e-9);
        assert!(layout(&[], Kind::Bar).is_none());
    }
}

/// Loads the `<stoma-chart>` element that adds the keyboard and pointer
/// readout to server-rendered charts.
#[component]
pub async fn script(cx: &Cx) -> Result<impl View> {
    Ok(view! { <script type="module" src=(asset!("assets/stoma-chart.js"))></script> })
}
