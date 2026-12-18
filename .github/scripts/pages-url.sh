#!/usr/bin/env bash
# Prints the setup site's address with a trailing slash, for the web app's
# BABEL_BMS_PAGES_URL (the on-board page fetches the release list from it).
#
# 1. The PAGES_URL Actions variable, when set, wins: an override.
# 2. Otherwise the address GitHub Pages reports for this repository, which is
#    the custom domain when one is set (needs `pages: read` on the token).
# 3. Otherwise nothing: the web app's built-in default applies.
set -euo pipefail

url="${PAGES_URL:-}"
if [ -z "$url" ]; then
  url=$(gh api "repos/$GITHUB_REPOSITORY/pages" -q '.html_url // empty' 2>/dev/null || true)
fi
if [ -n "$url" ]; then
  case "$url" in */) ;; *) url="$url/" ;; esac
  echo "$url"
fi
