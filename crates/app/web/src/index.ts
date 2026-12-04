// Console web components, bundled into ../assets/stoma-chart.js.
import { localize } from "./stoma-chart"
import "./stoma-refresh"

// Module scripts run after parsing: show every server-rendered UTC time
// (`<time data-ts data-fmt>`) in the viewer's time zone.
localize(document.body)
