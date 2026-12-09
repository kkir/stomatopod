use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, class, view},
};

use crate::{
    components::{CODE_BLOCK, CODE_CHIP, DEPLOY_URL, EYEBROW, GITHUB_URL, README_URL, card::card},
    seo,
};

const SMALL_PRIMARY: &str = "inline-flex items-center px-[15px] py-2 rounded-[10px] text-[13px] font-semibold bg-grad-btn text-[#032621] shadow-glow no-underline";
const SMALL_SECONDARY: &str = "inline-flex items-center px-[15px] py-2 rounded-[10px] text-[13px] font-semibold border border-border-2 text-text-1 no-underline";

#[page("/get-started/", with(seo::GET_STARTED))]
pub async fn get_started_page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="mx-auto max-w-5xl px-4 sm:px-6 py-12 sm:py-16">
            <p class=(class!(EYEBROW, "mb-3"))>"Install"</p>
            <h1 class="font-display font-bold text-3xl sm:text-4xl tracking-tight text-text-1">"Get started"</h1>
            <p class="mt-4 text-text-2 text-[15px] leading-relaxed max-w-2xl">
                "Run Stomatopod from source, create a source, and send it your first data. You need a long auth secret, a strong first-boot admin password, and an admin email."
            </p>

            <div class="mt-10 space-y-4">
                card(
                    title: Some("1. Prerequisites"),
                    <ul class="list-disc pl-5 space-y-1.5 text-[13px] text-text-2 leading-relaxed">
                        <li>
                            "Install "
                            <a
                                class="text-teal-hi underline"
                                href="https://mise.jdx.dev/getting-started.html"
                                target="_blank"
                                rel="noopener noreferrer"
                            >
                                "mise"
                            </a>
                            "."
                        </li>
                    </ul>
                )

                card(
                    title: Some("2. Clone the repo"),
                    <pre class=(CODE_BLOCK)>(format!("git clone {GITHUB_URL}.git\ncd stomatopod"))</pre>
                )

                card(
                    title: Some("3. Configure"),
                    <pre class=(CODE_BLOCK)>"mise install\nmise run config:init\n# Set auth.secret_key in stomatopod.toml, or:\nexport STOMATOPOD_AUTH__SECRET_KEY=\"$(openssl rand -hex 32)\"\nexport STOMATOPOD_ADMIN_PASSWORD=\"$(openssl rand -base64 24)\"\nexport STOMATOPOD_ADMIN_EMAIL=\"you@example.com\""</pre>
                )

                card(
                    title: Some("4. Run"),
                    <pre class=(CODE_BLOCK)>"mise run dev\n# Console at http://localhost:8080\n# JSON API at /api/v1, OTLP at /v1/metrics"</pre>
                    <p class="mt-3 text-muted-1 text-[13px]">
                        "Seed demo traffic with "
                        <code class=(CODE_CHIP)>"mise run seed"</code>
                        " while the server is up."
                    </p>
                )

                card(
                    title: Some("5. Send data"),
                    <p class="text-[13px] text-text-2 leading-relaxed mb-3">
                        "Create a source in the console (or "
                        <code class=(CODE_CHIP)>"POST /api/v1/sources"</code>
                        "), copy its ingest key, then push events and metrics:"
                    </p>
                    <pre class=(CODE_BLOCK)>"curl -X POST http://localhost:8080/api/v1/metrics \\\n  -H \"Authorization: Bearer $INGEST_KEY\" -H 'Content-Type: application/json' \\\n  -d '[{\"name\":\"cpu.usage\",\"value\":0.42,\"tags\":{\"host\":\"web-1\"}}]'\n\n# or a file\nSTOMATOPOD_INGEST_KEY=$INGEST_KEY stoma import metrics pump-7.csv --tag device:pump-7"</pre>
                    <p class="mt-3 text-muted-1 text-[13px]">
                        "OpenTelemetry exporters can point at "
                        <code class=(CODE_CHIP)>"/v1/metrics"</code>
                        " with the same key. For a website, paste the tracker snippet from the source page instead."
                    </p>
                )

                card(
                    title: Some("6. Production"),
                    <p class="text-[13px] text-text-2 leading-relaxed mb-3">
                        "Use Docker Compose or the published image. Mount a volume at "
                        <code class=(CODE_CHIP)>"/app/data"</code>
                        " so your data survives restarts."
                    </p>
                    <div class="flex flex-wrap gap-3">
                        <a class=(SMALL_PRIMARY) href=(DEPLOY_URL) target="_blank" rel="noopener noreferrer">"Read DEPLOY.md"</a>
                        <a class=(SMALL_SECONDARY) href=(GITHUB_URL) target="_blank" rel="noopener noreferrer">"GitHub repository"</a>
                        <a class=(SMALL_SECONDARY) href=(README_URL) target="_blank" rel="noopener noreferrer">"Full README"</a>
                    </div>
                )
            </div>
        </div>
    })
}
