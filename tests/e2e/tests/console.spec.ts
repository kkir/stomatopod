/**
 * The console end to end: sources list, the web traffic overview fed by the
 * real tracker, filters and ranges, funnels, keys, settings, alerts, the
 * password form and docs. Every page is server-rendered, so a navigation
 * that returns 200 has rendered its data.
 */
import { test, expect, type Page } from "@playwright/test";
import {
  ADMIN_PASSWORD,
  createSite,
  expectNoError,
  login,
  openTrackedFixture,
  postEvent,
  waitForPageviews,
} from "./helpers";

const uniq = (prefix: string) => `${prefix} ${Date.now().toString(36)}`;
const host = (prefix: string) =>
  `${prefix}-${Date.now().toString(36)}.example`;

/** Navigate and require a 200. */
async function open(page: Page, url: string) {
  const res = await page.goto(url);
  expect(res?.status(), url).toBe(200);
  await expectNoError(page);
}

test("sources list shows a new source and its overview", async ({ page }) => {
  await login(page);
  const name = uniq("Overview Co");
  const site = await createSite(page, name, host("overview"));

  await open(page, "/");
  await expect(page.getByRole("heading", { name: "Sources" })).toBeVisible();
  await page.getByRole("link", { name: new RegExp(name) }).click();
  await expect(page).toHaveURL(new RegExp(`/sites/${site.id}$`));

  // An empty website leads with the tracker snippet.
  await expect(page.getByText("Start collecting")).toBeVisible();
  await expect(page.locator("pre code").first()).toContainText(
    `data-site="${site.public_key}"`,
  );
  for (const heading of ["Pages", "Sources", "Locations", "Technology"]) {
    await expect(
      page.getByRole("heading", { name: heading, exact: true }),
    ).toBeVisible();
  }
  // Sub-tabs are links that keep the rest of the view.
  await page.getByRole("link", { name: "Entry", exact: true }).click();
  await expect(page).toHaveURL(/pages=entry/);
  await expect(page.getByRole("columnheader", { name: "Bounce" })).toHaveCount(0);
  await expectNoError(page);
});

test("tracker pageviews reach the overview; range, compare and filters", async ({
  page,
}) => {
  await login(page);
  const site = await createSite(page, uniq("Track"), host("track"));

  await openTrackedFixture(page, site.public_key);
  await postEvent(page.request, site.public_key, "pageview", `https://${site.domain}/home`);
  await waitForPageviews(page.request, site.id, 2);

  await open(page, `/sites/${site.id}`);
  await expect(page.getByText("Start collecting")).toHaveCount(0);
  await expect(page.getByText("Pageviews", { exact: true }).first()).toBeVisible();
  await expect(page.locator("stoma-chart")).toBeVisible();

  // Range.
  await page
    .getByRole("navigation", { name: "Time range" })
    .getByRole("link", { name: "7 days" })
    .click();
  await expect(page).toHaveURL(/range=7d/);

  // Compare.
  await page.getByRole("link", { name: "Compare to previous period" }).click();
  await expect(page).toHaveURL(/compare=1/);
  await expect(
    page.getByRole("link", { name: "Compare to previous period" }),
  ).toHaveAttribute("aria-pressed", "true");

  // Add a filter through the form, then remove it.
  await page.getByText("Add filter", { exact: true }).click();
  const form = page.getByRole("form", { name: "Add filter" });
  await form.getByLabel("Value").fill("/home");
  await form.getByLabel("Operator").selectOption("contains");
  await form.getByRole("button", { name: "Apply" }).click();
  await expect(page).toHaveURL(/filter=url:contains:\/home/);
  await expect(page.getByText("Page contains /home")).toBeVisible();
  await expect(page).toHaveURL(/range=7d/);
  await page.getByRole("link", { name: "Remove filter: Page contains /home" }).click();
  await expect(page.getByText("Page contains /home")).toHaveCount(0);
  await expectNoError(page);

  // CSV export is the API's, with the session cookie.
  const csv = await page.request.get(
    `/api/v1/sites/${site.id}/top-pages?range=30d&format=csv`,
  );
  expect(csv.status()).toBe(200);
  expect(csv.headers()["content-type"] ?? "").toContain("csv");
});

test("funnel shows conversion after seeded traffic, then deletes", async ({
  page,
}) => {
  await login(page);
  const site = await createSite(page, uniq("Funnel"), host("funnel"));

  // Two sessions sign up, one doesn't.
  for (const [i, signup] of [
    [0, true],
    [1, true],
    [2, false],
  ] as const) {
    const ua = `Mozilla/5.0 (X11; Linux x86_64) Chrome/120.0 Session/${i}`;
    await postEvent(page.request, site.public_key, "pageview", `https://${site.domain}/start`, ua);
    if (signup) {
      await postEvent(page.request, site.public_key, "signup", `https://${site.domain}/thanks`, ua);
    }
  }
  await waitForPageviews(page.request, site.id, 3);

  await open(page, `/sites/${site.id}/funnels`);
  const name = uniq("Signup path");
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Step 1 event name").fill("pageview");
  await page.getByLabel("Step 1 label").fill("Landing");
  await page.getByLabel("Step 2 event name").fill("signup");
  await page.getByLabel("Step 2 label").fill("Signed up");
  await page.getByRole("button", { name: "Create funnel" }).click();

  await expect(page).toHaveURL(new RegExp(`/sites/${site.id}/funnels/[0-9A-Z]{26}`));
  await expect(page.getByRole("heading", { name })).toBeVisible();
  await expect(page.getByText("1. Landing")).toBeVisible();
  await expect(page.getByText(/^3 sessions/)).toBeVisible();
  await expect(page.getByText("2. Signed up")).toBeVisible();
  await expect(page.getByText(/^2 sessions/)).toBeVisible();

  await page.getByRole("button", { name: "Delete funnel" }).click();
  await expect(page).toHaveURL(new RegExp(`/sites/${site.id}/funnels$`));
  await expect(page.getByRole("link", { name })).toHaveCount(0);
});

test("an ingest key is shown once, works, and can be revoked", async ({
  page,
}) => {
  await login(page);
  const site = await createSite(page, uniq("Keys"), host("keys"));

  await open(page, `/sites/${site.id}/keys`);
  const keyName = `ingest-${Date.now().toString(36)}`;
  await page.getByLabel("Name", { exact: true }).fill(keyName);
  await page.getByRole("button", { name: "Create key" }).click();
  await expect(page.getByText(/won't be shown again/)).toBeVisible();
  const secret = (await page.locator("pre code").first().innerText()).trim();
  expect(secret.startsWith("sk_live_")).toBeTruthy();

  const ingest = await page.request.post("/api/v1/ingest", {
    headers: { authorization: `Bearer ${secret}` },
    data: { name: "e2e_key_event", properties: { ok: true } },
  });
  expect(ingest.status()).toBe(204);

  await page.getByRole("button", { name: `Revoke ${keyName}` }).click();
  await expect(page.getByRole("cell", { name: keyName })).toHaveCount(0);
  const after = await page.request.post("/api/v1/ingest", {
    headers: { authorization: `Bearer ${secret}` },
    data: { name: "after_revoke" },
  });
  expect(after.status()).toBe(401);
});

test("settings: rename, destination, digest, and an alert", async ({ page }) => {
  await login(page);
  const site = await createSite(page, uniq("Settings"), host("settings"));
  const settings = `/sites/${site.id}/settings`;

  await open(page, settings);
  const newName = uniq("Renamed");
  await page.getByLabel("Name", { exact: true }).fill(newName);
  await page.getByRole("button", { name: "Save" }).first().click();
  await expect(page.getByText("Saved.")).toBeVisible();
  await expect(page.getByRole("heading", { name: newName, level: 1 })).toBeVisible();

  // Alerts point at Settings until a destination exists.
  await open(page, `/sites/${site.id}/alerts`);
  await expect(page.getByText("No notification destinations yet")).toBeVisible();

  // Telegram needs no DNS lookup when added (webhook hosts must resolve).
  await open(page, settings);
  const chat = `-100${Date.now()}`;
  await page.getByLabel("Kind", { exact: true }).selectOption("telegram");
  await page.getByLabel("URL, or chat ID for Telegram").fill(chat);
  await page.getByLabel(/^Secret/).fill("123456:not-a-real-token");
  await page.getByRole("button", { name: "Add destination" }).click();
  await expect(page.getByText("Destination added.")).toBeVisible();
  await expect(page.getByText(chat)).toBeVisible();

  // Test-fire reports a result either way (the token is fake).
  await page.getByRole("button", { name: `Send a test to ${chat}` }).click();
  await expect(
    page.getByText(/Test message delivered|Test failed/).first(),
  ).toBeVisible({ timeout: 30_000 });

  // Digest.
  await page.getByLabel("Send a digest").check();
  await page.getByRole("button", { name: "Save" }).nth(1).click();
  await expect(page.getByLabel("Send a digest")).toBeChecked();
  await expect(page.getByRole("button", { name: "Send a test", exact: true })).toBeVisible();

  // Alert.
  await open(page, `/sites/${site.id}/alerts`);
  await page.getByLabel("Threshold (%)").fill("250");
  await page.getByRole("button", { name: "Add alert" }).click();
  await expect(page.getByText(/250% more pageviews/)).toBeVisible();
});

test("password form checks the confirmation and the current password", async ({
  page,
}) => {
  await login(page);
  await open(page, "/keys");
  await page.getByLabel("Current password").fill(ADMIN_PASSWORD);
  await page.getByLabel("New password", { exact: true }).fill("long-enough-pass");
  await page.getByLabel("Confirm new password").fill("long-enough-other");
  await page.getByRole("button", { name: "Change password" }).click();
  await expect(page.getByText(/confirmation differ/)).toBeVisible();

  await page.getByLabel("Current password").fill("not-the-password");
  await page.getByLabel("New password", { exact: true }).fill("long-enough-pass");
  await page.getByLabel("Confirm new password").fill("long-enough-pass");
  await page.getByRole("button", { name: "Change password" }).click();
  await expect(page.getByText(/current password is incorrect/)).toBeVisible();
});

test("docs render with a table of contents", async ({ page }) => {
  await login(page);
  await open(page, "/docs");
  const toc = page.getByRole("navigation", { name: "On this page" });
  await expect(toc).toBeVisible();
  await toc.getByRole("link").first().click();
  await expect(page.locator("article")).toContainText("data-site");
  await expect(page.locator("article")).toContainText("tracker.js");
});
