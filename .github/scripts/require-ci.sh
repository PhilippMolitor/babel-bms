#!/usr/bin/env bash
# Succeeds once the commit being released is on main and the gate (ci.yml)
# has passed for it there; fails otherwise. A release is built from a tag,
# and a tag can point at any commit: without this a release could ship code
# that never passed the gate, or that was never merged.
#
# A tag pushed right after a merge finds the gate still running, so this
# waits for it (up to WAIT_MINUTES) instead of failing.
#
# Needs `contents: read` and `actions: read` on the token (GH_TOKEN).
set -euo pipefail

repo="${GITHUB_REPOSITORY:?}"
sha="${GITHUB_SHA:?}"
wait_minutes="${WAIT_MINUTES:-30}"

# main is at the commit ("identical") or has moved past it ("ahead").
where=$(gh api "repos/$repo/compare/$sha...main" -q .status)
case "$where" in
  identical | ahead) ;;
  *)
    echo "::error::$sha is not on main (compared with it, main is $where): merge first, then tag main."
    exit 1
    ;;
esac

runs="repos/$repo/actions/workflows/ci.yml/runs?head_sha=$sha&branch=main&event=push&per_page=1"
for ((i = 0; i < wait_minutes * 4; i++)); do
  state=$(gh api "$runs" -q '.workflow_runs[0] | "\(.status) \(.conclusion)"' || true)
  case "$state" in
    "completed success")
      echo "The gate passed for $sha on main."
      exit 0
      ;;
    "completed "*)
      echo "::error::The gate did not pass for $sha on main (${state#completed }): fix main, then tag the fixed commit."
      exit 1
      ;;
  esac
  if ((i % 4 == 0)); then
    case "$state" in "" | null*) state="no run yet" ;; esac
    echo "Waiting for the gate on $sha ($state)."
  fi
  sleep 15
done
echo "::error::No finished gate run for $sha on main after $wait_minutes minutes."
exit 1
