import type { SpreadsheetChartSpec } from '@/lib/ipc/spreadsheet';
/**
 * The headless chart page: the ONE place Rust reaches the frontend's chart
 * implementation.
 *
 * `chart_render` (apps/desktop/src-tauri/src/chart_render/) drives a pinned
 * headless Chromium, sets this bundle as the page content, and calls the
 * functions exposed on `window.glassworkChartRender`. Everything the drawn
 * chart depends on — the spec builder, vega, vega-lite, vega-embed and the
 * CSP interpreter — is the code the user's own screen runs. Nothing here
 * re-implements a chart; if it did, the two would drift and the whole
 * argument for this pipeline would collapse.
 *
 * THE DELTAS FROM THE SCREEN, both deliberate and both confined to the
 * EMBED OPTIONS so the spec itself stays byte-identical to the card's:
 *
 * 1. `renderer: 'svg'` instead of `'canvas'`. The SVG string is a readable
 *    golden and rasterizes deterministically through the same resvg path
 *    the sheet renderer already uses.
 * 2. `config.font` pinned to the bundled Inter face. On screen, vega leaves
 *    the font to the webview's `sans-serif` — Helvetica on macOS, Segoe UI
 *    on Windows — so there is no single thing "the user sees" to match.
 *    Vega MEASURES text to lay out axes and legends, so an unpinned font
 *    would make label widths, wrapping, rotation and legend geometry differ
 *    per machine and every golden would be machine-local.
 *
 * Nothing else is changed. In particular `{ ast: true, expr: interpreter,
 * actions: false }` is kept: the interpreter costs nothing here and keeps
 * the headless render on the same vega code path as the screen.
 */
import { resetSVGDefIds } from 'vega';
import vegaEmbed, { type Result, type VisualizationSpec } from 'vega-embed';
import { expressionInterpreter } from 'vega-interpreter';
import {
  CHART_CARD_INSETS_PX,
  vegaEmbedOptions,
  vegaLiteSpecFromChart,
  type ResolvedChartData,
} from '@/components/workbench/spreadsheet/spreadsheetChartVega';

/**
 * The bundled face served to this page through a local `@font-face` by the
 * Rust side. Fonts come from GlassWork's own bytes, never from the host —
 * that is the single difference between goldens that hold on CI and
 * goldens that fail on whichever machine happens to have a font installed.
 */
const HEADLESS_FONT = 'Inter';

/**
 * The chart card reserves asymmetric room for chart chrome
 * (SpreadsheetChartCard.tsx). Sizing is `'container'` on both axes, so
 * getting this wrong would silently change every axis layout relative to
 * the screen.
 */

/** A font that does not exist, for the fallback-width probe below. */
const ABSENT_FAMILY = 'GlassWorkNoSuchFace';

let fontsReady: Promise<void> | null = null;

/**
 * Wait for the bundled faces to actually load. Vega measures text the
 * instant it lays out, so embedding before the face is ready silently
 * measures against the fallback and produces a different chart.
 */
function ensureFonts(): Promise<void> {
  fontsReady ??= (async () => {
    await Promise.all([
      document.fonts.load(`400 12px ${HEADLESS_FONT}`),
      document.fonts.load(`600 12px ${HEADLESS_FONT}`),
    ]);
    await document.fonts.ready;
  })();
  return fontsReady;
}

/** Embed options: the card's, with the two documented deltas applied. */
function headlessEmbedOptions() {
  return {
    ...vegaEmbedOptions(expressionInterpreter),
    renderer: 'svg' as const,
    config: { font: HEADLESS_FONT },
  };
}

/**
 * Draw one Vega-Lite spec and return the SVG markup.
 *
 * Substrate-free: the spec is JSON and this neither knows nor asks where it
 * came from. The host element is created and destroyed per call so a reused
 * page cannot leak state between renders, and `resetSVGDefIds()` rewinds
 * vega's global clip/gradient counters so the Nth render of a spec emits
 * the same ids as the first — without it every golden would depend on how
 * many charts were drawn before it.
 */
async function renderVegaLite(
  spec: Record<string, unknown>,
  widthPx: number,
  heightPx: number
): Promise<string> {
  await ensureFonts();
  const host = document.createElement('div');
  host.style.position = 'absolute';
  host.style.left = '0';
  host.style.top = '0';
  host.style.width = `${Math.max(1, widthPx - CHART_CARD_INSETS_PX.left - CHART_CARD_INSETS_PX.right)}px`;
  host.style.height = `${Math.max(1, heightPx - CHART_CARD_INSETS_PX.top - CHART_CARD_INSETS_PX.bottom)}px`;
  document.body.appendChild(host);
  let result: Result | null = null;
  try {
    resetSVGDefIds();
    result = await vegaEmbed(host, spec as unknown as VisualizationSpec, headlessEmbedOptions());
    const svg = host.querySelector('svg');
    if (!svg) throw new Error('vega-embed produced no <svg> element');
    return svg.outerHTML;
  } finally {
    result?.finalize();
    host.remove();
  }
}

/**
 * The spec builders a substrate may ask for by name.
 *
 * Naming them here rather than passing JavaScript from Rust is what keeps
 * the seam narrow: Rust sends a builder name and JSON arguments, and cannot
 * ask this page to run anything else. A deck or a document adds its own
 * entry beside this one and reuses every line below it unchanged.
 */
const SPEC_BUILDERS: Record<string, (...args: never[]) => Record<string, unknown>> = {
  vegaLiteSpecFromChart: ((spec: SpreadsheetChartSpec, resolved: ResolvedChartData) =>
    vegaLiteSpecFromChart(spec, resolved)) as (...args: never[]) => Record<string, unknown>,
};

function buildSpec(builder: string, args: unknown[]): Record<string, unknown> {
  const build = SPEC_BUILDERS[builder];
  if (!build) {
    throw new Error(
      `Unknown spec builder '${builder}'. This page exposes: ${Object.keys(SPEC_BUILDERS).join(', ')}.`
    );
  }
  return build(...(args as never[]));
}

/**
 * Evidence that this page draws with the bundled face and not a host font.
 *
 * `families` is every face the document knows; it must be exactly the ones
 * Rust injected. The two widths are the load-bearing half: if Inter had
 * failed to load, both measurements would fall back to the same default
 * font and come out EQUAL. Different widths prove the bundled face is the
 * one being measured, which is the measurement vega's whole layout rests
 * on.
 */
function fontProbe(): { families: string[]; bundledWidth: number; fallbackWidth: number } {
  const canvas = document.createElement('canvas');
  const context = canvas.getContext('2d');
  if (!context) throw new Error('no 2d context for the font probe');
  const sample = 'Revenue by segment 1,234.50';
  const measure = (family: string) => {
    context.font = `400 12px ${family}`;
    return context.measureText(sample).width;
  };
  const families: string[] = [];
  document.fonts.forEach((face) => families.push(face.family));
  return {
    families: families.sort(),
    bundledWidth: measure(HEADLESS_FONT),
    fallbackWidth: measure(ABSENT_FAMILY),
  };
}

const api = { buildSpec, renderVegaLite, fontProbe, font: HEADLESS_FONT };

declare global {
  interface Window {
    glassworkChartRender?: typeof api;
  }
}

window.glassworkChartRender = api;

export type GlassWorkChartRender = typeof api;
