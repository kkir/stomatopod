//! `/sites/{source_id}/funnels`: list funnels and define new ones.
//!
//! A funnel is a sequence of events (a pageview of a URL, a custom event);
//! its page shows how many sessions reached each step.

use http::Method;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page},
    view::{View, attributes, view},
};

use super::{Tab, source_id, url};
use crate::{
    analytics::SELECT,
    api::{
        self,
        types::{CreateFunnelBody, FilterDraft, FunnelStepDraft, FunnelsList},
    },
    components::{
        button::button,
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
    },
};

pub mod funnel_id;

/// Step rows in the form; unused rows are left blank.
const STEPS: usize = 6;

/// Fields a step can be narrowed by.
const STEP_FIELDS: [(&str, &str); 10] = [
    ("url", "Page"),
    ("referrer", "Referrer"),
    ("country", "Country"),
    ("browser", "Browser"),
    ("os", "OS"),
    ("device_type", "Device"),
    ("utm_source", "UTM source"),
    ("utm_medium", "UTM medium"),
    ("utm_campaign", "UTM campaign"),
    ("event_name", "Event name"),
];

#[page(with(Tab::Funnels))]
async fn funnels_page(cx: &Cx) -> Result<impl View> {
    render(cx, NewFunnel::default(), None).await
}

/// The form: `name`, then per step `label_N`, `event_N`, `field_N`, `op_N`
/// and `value_N`.
#[derive(Deserialize, Default, Clone)]
struct NewFunnel {
    #[serde(default)]
    name: String,
    #[serde(flatten)]
    steps: std::collections::BTreeMap<String, String>,
}

impl NewFunnel {
    fn get(&self, key: &str, i: usize) -> String {
        self.steps
            .get(&format!("{key}_{i}"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    fn body(&self) -> std::result::Result<CreateFunnelBody, &'static str> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Name the funnel.");
        }
        let steps: Vec<FunnelStepDraft> = (0..STEPS)
            .filter_map(|i| {
                let event = self.get("event", i);
                if event.is_empty() {
                    return None;
                }
                let value = self.get("value", i);
                let filters = if value.is_empty() {
                    Vec::new()
                } else {
                    vec![FilterDraft {
                        field: self.get("field", i),
                        op: self.get("op", i),
                        value,
                    }]
                };
                let label = self.get("label", i);
                Some(FunnelStepDraft {
                    name: if label.is_empty() {
                        event.clone()
                    } else {
                        label
                    },
                    event_name: event,
                    filters,
                })
            })
            .collect();
        if steps.len() < 2 {
            return Err("A funnel needs at least two steps with an event name.");
        }
        Ok(CreateFunnelBody {
            name: name.to_string(),
            steps,
        })
    }
}

#[page(POST, with(Tab::Funnels))]
async fn create_funnel(cx: &Cx, Form(form): Form<NewFunnel>) -> Result<impl View> {
    let id = *source_id(cx)?;
    let problem = match form.body() {
        Err(p) => p.to_string(),
        Ok(body) => {
            let created: std::result::Result<serde_json::Value, String> = api::send(
                cx,
                Method::POST,
                &format!("/api/v1/sites/{id}/funnels"),
                &body,
            )
            .await?;
            match created {
                Ok(f) => {
                    let fid = f.get("id").and_then(|v| v.as_str()).unwrap_or_default();
                    return Err(see_other(url(id, &format!("/funnels/{fid}"))).into());
                }
                Err(msg) => msg,
            }
        }
    };
    render(cx, form, Some(problem)).await
}

async fn render<'a>(
    cx: &'a Cx,
    form: NewFunnel,
    problem: Option<String>,
) -> Result<impl View + use<'a>> {
    let id = *source_id(cx)?;
    let list: FunnelsList = api::get(cx, &format!("/api/v1/sites/{id}/funnels")).await?;
    let rows: Vec<(usize, [String; 5])> = (0..STEPS)
        .map(|i| {
            let event = form.get("event", i);
            let event = if event.is_empty() && i == 0 && form.name.is_empty() {
                "pageview".to_string()
            } else {
                event
            };
            (
                i,
                [
                    form.get("label", i),
                    event,
                    form.get("field", i),
                    form.get("op", i),
                    form.get("value", i),
                ],
            )
        })
        .collect();
    Ok(view! {
        <div class="grid gap-6 lg:grid-cols-[18rem_1fr]">
            <section aria-labelledby="funnels-heading">
                <h2 id="funnels-heading" class="mb-3 text-sm font-semibold">"Funnels"</h2>
                if list.funnels.is_empty() {
                    <p class="text-sm text-muted-foreground">
                        "None yet. A funnel shows how visitors move through steps, such as landing → signup → purchase, and where they drop off."
                    </p>
                } else {
                    <ul class="grid gap-1 text-sm">
                        for f in &list.funnels {
                            <li>
                                <a
                                    class="underline-offset-4 hover:underline"
                                    href=(url(id, &format!("/funnels/{}", f.id)))
                                >
                                    (&f.name)
                                </a>
                            </li>
                        }
                    </ul>
                }
            </section>
            card(
                card_header(
                    card_title("New funnel")
                    card_description(
                        "Each step is an event name: "
                        <code class="font-mono">"pageview"</code>
                        " for page visits, or a custom event. Narrow a step with a filter, such as Page starts with /pricing. Leave unused rows blank."
                    )
                )
                card_content(
                    <form method="post" class="grid gap-4">
                        if let Some(p) = &problem {
                            <p role="alert" class="text-sm text-destructive">(p)</p>
                        }
                        <div class="grid max-w-sm gap-2">
                            label(attrs: attributes! { for="funnel-name" }, "Name")
                            input(
                                attrs: attributes! {
                                    id="funnel-name" name="name" required=(true)
                                    maxlength="100" placeholder="Signup flow" value=(&form.name)
                                }
                            )
                        </div>
                        <fieldset class="grid gap-3">
                            <legend class="mb-2 text-sm font-medium">"Steps"</legend>
                            for (i, [lbl, event, field, op, value]) in &rows {
                                <div
                                    class="grid gap-2 sm:grid-cols-[auto_1fr_1fr_auto_auto_1fr] sm:items-center"
                                    role="group"
                                    aria-label=(format!("Step {}", i + 1))
                                >
                                    <span class="text-sm text-muted-foreground tabular-nums">(i + 1)"."</span>
                                    input(
                                        attrs: attributes! {
                                            name=(format!("event_{i}")) value=(event)
                                            placeholder="Event name"
                                            aria-label=(format!("Step {} event name", i + 1))
                                        }
                                    )
                                    input(
                                        attrs: attributes! {
                                            name=(format!("label_{i}")) value=(lbl)
                                            placeholder="Label (optional)"
                                            aria-label=(format!("Step {} label", i + 1))
                                        }
                                    )
                                    <select
                                        name=(format!("field_{i}"))
                                        class=(SELECT)
                                        aria-label=(format!("Step {} filter field", i + 1))
                                    >
                                        for (v, t) in STEP_FIELDS {
                                            <option value=(v) selected=(v == field.as_str())>(t)</option>
                                        }
                                    </select>
                                    <select
                                        name=(format!("op_{i}"))
                                        class=(SELECT)
                                        aria-label=(format!("Step {} filter operator", i + 1))
                                    >
                                        for (v, t) in crate::query::FILTER_OPS {
                                            <option value=(v) selected=(v == op.as_str())>(t)</option>
                                        }
                                    </select>
                                    input(
                                        attrs: attributes! {
                                            name=(format!("value_{i}")) value=(value)
                                            placeholder="Filter value (optional)"
                                            aria-label=(format!("Step {} filter value", i + 1))
                                        }
                                    )
                                </div>
                            }
                        </fieldset>
                        <div>
                            button(attrs: attributes! { type="submit" }, "Create funnel")
                        </div>
                    </form>
                )
            )
        </div>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(pairs: &[(&str, &str)]) -> NewFunnel {
        NewFunnel {
            name: "Signup".into(),
            steps: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn builds_steps() {
        let body = form(&[
            ("event_0", "pageview"),
            ("field_0", "url"),
            ("op_0", "eq"),
            ("value_0", "/"),
            ("event_2", "signup"),
            ("label_2", "Signed up"),
        ])
        .body()
        .unwrap();
        assert_eq!(body.steps.len(), 2);
        assert_eq!(body.steps[0].name, "pageview");
        assert_eq!(body.steps[0].filters[0].value, "/");
        assert_eq!(body.steps[1].name, "Signed up");
        assert!(body.steps[1].filters.is_empty());
    }

    #[test]
    fn needs_two_steps() {
        assert!(form(&[("event_0", "pageview")]).body().is_err());
    }
}
