#!/usr/bin/env bash
# Sets BABEL_BMS_PAGES_URL for the job's later steps: the setup site's address
# with a trailing slash (the on-board page fetches the release list from it).
#
# 1. The PAGES_URL Actions variable, when set, wins: an override.
# 2. Otherwise the address GitHub Pages reports for this repository, which is
#    the custom domain when one is set (needs `pages: read` on the token).
# 3. Otherwise nothing: the web app's built-in default applies.
set -euo pipefail

url="${PAGES_URL:-}"
if [ -z "$url" ]; then
  # On an error gh prints the answer's body, which is no address.
  url=$(gh api "repos/$GITHUB_REPOSITORY/pages" -q '.html_url // empty' 2>/dev/null) || url=""
fi
if [ -n "$url" ]; then
  case "$url" in */) ;; *) url="$url/" ;; esac
  echo "BABEL_BMS_PAGES_URL=$url" >> "$GITHUB_ENV"
fi
echo "Setup site: ${url:-built-in default}"
