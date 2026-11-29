# Project site

The GitHub Pages site shows Tuna Desktop beside GNOME 51: paired screens
with their pixel difference, window-motion curves, the paired benchmark and
the parity ledger. Every figure on it links to the CI run or the committed
document it came from.

## How it is built

[`scripts/tuna-site`](../scripts/tuna-site) has two steps.

`fetch` finds, for each artifact below, the newest successful run on `main`
of the workflow that produces it and still holds the artifact (artifacts
expire after 14 days). It downloads the artifact through the REST API and
keeps only the files the site reads. `sources.json` records the run behind
each artifact, or why none was found.

| Artifact | Workflow | Section |
| --- | --- | --- |
| `marlin-performance` | `performance-baseline.yml` | hero frames, overview/desktop/banner/top-bar pairs, benchmarks |
| `native-gnome51-reference`, `native-tuna-reference` | `ci.yml` | Alt+Tab and Super+Tab pairs on the installed Marlin image |
| `gtk-shell` (`motion-pairing/comparison.json`) | `ci.yml` | motion charts and the per-family table |
| `overview-demo` | `ci.yml` | the recorded overview clip |

`build` writes `_site/` from the fetched data, the committed
[parity ledger](parity-ledger.md) and the measurement tables of
[gnome-parity.md](gnome-parity.md), plus the style sheet and script in
[`site/`](../site). Each pair is measured as
[`scripts/lib/tuna-parity-compare.py`](../scripts/lib/tuna-parity-compare.py)
measures it: the mean channel difference, and the share of pixels whose
difference is above 24 levels. Clock digits and the pointer count against
Tuna Desktop. Images are re-encoded as JPEG. The build needs Pillow
(`python3-pil`) only when there are images to measure.

A missing artifact never fails the build. Its section shows "No current
capture" and names the artifact and workflow. Without the performance
artifact the hero falls back to the committed 2026-10-04 pair in
[`docs/perf/2026-10-04-marlin-gnome51-fresh`](perf/2026-10-04-marlin-gnome51-fresh).
Without the `overview-demo` artifact, the clip falls back to the committed
[`docs/walkthrough/overview-demo.mp4`](walkthrough/overview-demo.mp4).

The page needs no JavaScript to read. The script adds the before/after
slider, plays the hero frames on both sides in step, and replays measured
window geometry. When the reader asks for reduced motion, nothing starts
on its own: the hero, the replays and the clip wait for a press of Play.

## Deployment

[`.github/workflows/pages.yml`](../.github/workflows/pages.yml) runs on every
push to `main` and on manual dispatch. It runs the generator's tests,
fetches, builds and deploys with `actions/upload-pages-artifact` and
`actions/deploy-pages`. Its token has `actions: read` for the artifacts;
only the deploy job gets `pages: write` and `id-token: write`. A pull request
that edits the generator, `site/` or the workflow runs the tests and a full
build without deploying. No `ci.yml` lane runs this tooling, so those files
select no proof lane.

A push to `main` starts this workflow alongside `ci.yml`, so a build uses the
previous successful CI run's artifacts. A manual dispatch picks up a newer
run, for example after a scheduled `performance-baseline.yml` run.

## Building locally

```sh
GH_TOKEN=$(gh auth token) scripts/tuna-site fetch --out target/site-data
scripts/tuna-site build --data target/site-data --out target/_site
python3 -m http.server --directory target/_site
python3 scripts/lib/tuna-site-tests.py
```

## What it does not show yet

- **Startup time.** The paired benchmark has no login-to-desktop
  measurement for either session, so the site shows no startup
  comparison. A GNOME and Tuna Desktop startup phase in
  `performance-baseline.yml` would add one.
- **A GNOME clip of the overview demo.** The recorded clip is Tuna Desktop
  only. The GNOME side of window motion is the sampled curves, and the hero
  steps through the paired benchmark's overview frames.
- **The nested reference frames.** The element-by-element numbers come from
  `scripts/tuna-gnome-reference` and `scripts/tuna-parity-capture`, which
  run on a developer machine. No CI job uploads their frames, so the site
  shows those measurements as the table in gnome-parity.md, not as images.
