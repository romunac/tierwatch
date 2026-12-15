#!/usr/bin/env bash
# Renders the site the way the weekly workflow publishes it. CI runs the
# same script on the real results from the data branch, so a change that
# would break Monday's run fails on the pull request instead.
#
# Usage: render-site.sh TIERWATCH RESULTS_DIR TARGETS_JSON OUT_DIR
#
# GITHUB_REPOSITORY and GITHUB_REPOSITORY_OWNER (set by GitHub Actions) give
# the Pages address for sitemap.xml; GITHUB_STEP_SUMMARY, when set, gets a
# Markdown summary of the run.
set -euo pipefail

if [ "$#" -ne 4 ]; then
  echo "usage: $0 TIERWATCH RESULTS_DIR TARGETS_JSON OUT_DIR" >&2
  exit 64
fi
tierwatch=$1
results=$2
targets=$3
out=$4

# https://<owner in lower case>.github.io/<repository>/
owner="${GITHUB_REPOSITORY_OWNER:?}"
owner="${owner,,}"
repository="${GITHUB_REPOSITORY:?}"
repository="${repository#*/}"

args=(site --results "$results" --targets "$targets" --out "$out"
  --base-url "https://${owner}.github.io/${repository}/")
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  args+=(--step-summary "$GITHUB_STEP_SUMMARY")
fi
"$tierwatch" "${args[@]}"
