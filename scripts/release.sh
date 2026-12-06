#!/usr/bin/env bash
# Glint, https://github.com/neilmartinmolina/glint
# Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.
#
# Publishes a GitHub release with Glint-Setup.exe and the portable exe attached:
#   bash scripts/release.sh 0.5.7
#
# It uses the GitHub sign-in Git already has on this PC (the one `git push`
# uses), only for this repository, and never prints or saves it.
set -euo pipefail

VERSION="${1:?Give the version, e.g. bash scripts/release.sh 0.5.3}"
REPO="neilmartinmolina/glint"
cd "$(dirname "$0")/.."
EXE="release/Glint-$VERSION-x64.exe"
SUM="$EXE.sha256"
NOTES_FILE="release/Glint-$VERSION-notes.md"

[ -f "$EXE" ] || { echo "Missing $EXE"; exit 1; }

TOKEN=$(printf 'protocol=https\nhost=github.com\n\n' | git credential fill 2>/dev/null | sed -n 's/^password=//p')
[ -n "$TOKEN" ] || { echo "Git has no GitHub sign-in stored here. Run 'git push' once, then try again."; exit 1; }

# Release notes: the notes file if there is one, else this version's
# section of CHANGELOG.md.
if [ -f "$NOTES_FILE" ]; then
  NOTES=$(cat "$NOTES_FILE")
else
  NOTES=$(awk -v v="## $VERSION" '$0==v{f=1;next} /^## /{f=0} f' CHANGELOG.md)
fi
json_escape() { sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/\t/\\t/g' | tr -d '\r' | awk '{printf "%s\\n", $0}'; }
BODY=$(printf '%s' "$NOTES" | json_escape)

api() { curl -sS -H "Authorization: Bearer $TOKEN" -H "Accept: application/vnd.github+json" -H "X-GitHub-Api-Version: 2022-11-28" "$@"; }
field() { grep -o "\"$1\": *\"[^\"]*\"" | head -1 | sed 's/.*: *"\(.*\)"/\1/'; }
number() { grep -o "\"$1\": *[0-9]*" | head -1 | sed 's/.*: *//'; }
# The request goes through a file: text passed on Windows' command line is
# re-encoded, which garbles characters like "›" and GitHub rejects it.
REQ="release/.request.json"
trap 'rm -f "$REQ"' EXIT
# Calls the API and splits out the HTTP status (last line).
call() { api -w '\n%{http_code}' "$@"; }

echo "Checking the sign-in..."
WHO=$(call "https://api.github.com/user")
echo "  GitHub status $(printf '%s' "$WHO" | tail -1), signed in as: $(printf '%s' "$WHO" | field login)"

echo "Looking for an existing v$VERSION release (drafts included)..."
LIST=$(call "https://api.github.com/repos/$REPO/releases?per_page=20")
# Pair each release's id (from its upload address) with its tag.
ID=$(printf '%s' "$LIST" | grep -oE '"upload_url": *"[^"]*/releases/[0-9]+|"tag_name": *"[^"]*"' \
  | awk -v t="\"v$VERSION\"" '/upload_url/{match($0,/[0-9]+$/); id=substr($0,RSTART)} /tag_name/{if (index($0,t)) {print id; exit}}' || true)

if [ -n "$ID" ]; then
  echo "  Found release $ID; publishing it and updating its notes."
  printf '%s' "{\"name\":\"Glint $VERSION\",\"body\":\"$BODY\",\"draft\":false,\"make_latest\":\"true\"}" > "$REQ"
  RESPONSE=$(call -X PATCH -H "Content-Type: application/json; charset=utf-8" --data-binary @"$REQ" "https://api.github.com/repos/$REPO/releases/$ID")
else
  echo "Creating release v$VERSION..."
  printf '%s' "{\"tag_name\":\"v$VERSION\",\"target_commitish\":\"main\",\"name\":\"Glint $VERSION\",\"body\":\"$BODY\",\"draft\":false,\"make_latest\":\"true\"}" > "$REQ"
  RESPONSE=$(call -X POST -H "Content-Type: application/json; charset=utf-8" --data-binary @"$REQ" "https://api.github.com/repos/$REPO/releases")
fi
STATUS=$(printf '%s' "$RESPONSE" | tail -1)
echo "  GitHub status $STATUS"
ID=$(printf '%s' "$RESPONSE" | number id)
if [ -z "$ID" ] || [ "${STATUS:0:1}" != "2" ]; then
  echo "GitHub said:"; printf '%s\n' "$RESPONSE" | head -30
  read -rp "Press Enter to close..." _ || true
  exit 1
fi

upload() {
  local file="$1" name out
  name=$(basename "$file")
  echo "Uploading $name..."
  out=$(call -X POST -H "Content-Type: application/octet-stream" --data-binary @"$file" \
    "https://uploads.github.com/repos/$REPO/releases/$ID/assets?name=$name")
  echo "  GitHub status $(printf '%s' "$out" | tail -1)"
  printf '%s' "$out" | grep -q '"browser_download_url"' || { echo "  GitHub said:"; printf '%s\n' "$out" | head -10; }
}
# Everything for this version: the setup, the portable exe and their checksums.
for f in release/Glint-"$VERSION"-* release/Glint-Setup.exe release/Glint-Setup.exe.sha256; do
  [ -f "$f" ] || continue
  case "$f" in *-notes.md) continue ;; esac
  upload "$f"
done

echo "Done: $(printf '%s' "$RESPONSE" | field html_url)"
read -rp "Press Enter to close..." _ || true
