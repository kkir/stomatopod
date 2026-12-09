use topcoat::{
    Result,
    context::Cx,
    view::{View, component, view},
};

/// Direction of a stat's change against the previous period.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Delta {
    Up(f64),
    Down(f64),
}

/// One headline number, as the console shows it on a source overview.
#[component]
pub async fn stat_tile(cx: &Cx, label: &str, value: &str, delta: Delta) -> Result<impl View> {
    let (visible, spoken, tone) = match delta {
        Delta::Up(pct) => (
            format!("▲ {pct:.1}%"),
            format!("up {pct:.1}% versus previous period"),
            "text-green",
        ),
        Delta::Down(pct) => (
            format!("▼ {pct:.1}%"),
            format!("down {pct:.1}% versus previous period"),
            "text-red",
        ),
    };
    Ok(view! {
        <div class="min-w-0">
            <div class="text-muted-1 text-[11px] uppercase tracking-[0.14em] font-semibold">(label)</div>
            // Clip-text gradients can drop the value for some assistive
            // technology; keep a plain copy for screen readers.
            <span class="sr-only">(value)</span>
            <div
                class="text-grad-value font-display text-[28px] sm:text-[40px] font-bold tracking-tight tabular-nums mt-1.5 leading-none break-all"
                aria-hidden="true"
            >
                (value)
            </div>
            <div class=(format!("inline-flex items-center gap-1 mt-2.5 text-[12.5px] font-semibold {tone}"))>
                <span class="sr-only">(spoken)</span>
                <span aria-hidden="true">(visible)</span>
            </div>
        </div>
    })
}
