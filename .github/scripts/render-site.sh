#!/usr/bin/env bash
# Renders the site the way the weekly workflow publishes it. CI runs the
# same script on the real results from the data branch, so a change that
# would break Monday's run fails on the pull request instead.
#
# Usage: render-site.sh TIERWATCH RESULTS_DIR TARGETS_JSON OUT_DIR
#
# GITHUB_REPOSITORY and GITHUB_REPOSITORY_OWNER (set by GitHub Actions) give
# the Pages address for sitemap.xml; without them no sitemap is written.
# GITHUB_STEP_SUMMARY, when set, gets a Markdown summary of the run.
set -euo pipefail

if [ "$#" -ne 4 ]; then
  echo "usage: $0 TIERWATCH RESULTS_DIR TARGETS_JSON OUT_DIR" >&2
  exit 64
fi
tierwatch=$1
results=$2
targets=$3
out=$4

args=(site --results "$results" --targets "$targets" --out "$out")
# On GitHub Actions the site is served at
# https://<owner in lower case>.github.io/<repository>/, which sitemap.xml
# needs. Run locally, without those variables, the site has no sitemap.
if [ -n "${GITHUB_REPOSITORY:-}" ] && [ -n "${GITHUB_REPOSITORY_OWNER:-}" ]; then
  owner="${GITHUB_REPOSITORY_OWNER,,}"
  repository="${GITHUB_REPOSITORY#*/}"
  args+=(--base-url "https://${owner}.github.io/${repository}/")
fi
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  args+=(--step-summary "$GITHUB_STEP_SUMMARY")
fi
"$tierwatch" "${args[@]}"
