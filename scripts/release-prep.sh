#!/bin/sh
# Prepares a release pull request: creates branch release-X.Y.Z from an
# up-to-date main, sets the version in Cargo.toml (and Cargo.lock), and moves
# the changelog's Unreleased entries under a new version heading.
#
# Usage: scripts/release-prep.sh X.Y.Z
set -eu

version="${1:-}"
case "$version" in
  "" ) echo "usage: make release-prep VERSION=x.y.z" >&2; exit 1 ;;
  v*) echo "use the version without the leading v (e.g. 0.2.0)" >&2; exit 1 ;;
esac
if ! printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'; then
  echo "\"$version\" isn't a semantic version like 0.2.0 or 0.2.0-rc1" >&2
  exit 1
fi

if ! git diff --quiet || ! git diff --cached --quiet; then
  echo "the working tree has uncommitted changes" >&2
  exit 1
fi
if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
  echo "tag v$version already exists" >&2
  exit 1
fi

git fetch --quiet origin main
git switch --quiet main
git merge --quiet --ff-only origin/main
branch="release-$version"
git switch --quiet -c "$branch"

sed -i.bak "s/^version = \".*\"/version = \"$version\"/" Cargo.toml && rm Cargo.toml.bak
cargo check --quiet

# The entries under [Unreleased] now belong to this version.
today=$(date +%Y-%m-%d)
awk -v heading="## [$version] - $today" '
  { print }
  /^## \[Unreleased\]$/ && !done { print ""; print heading; done = 1 }
' CHANGELOG.md > CHANGELOG.md.tmp && mv CHANGELOG.md.tmp CHANGELOG.md
if ! grep -q "^## \[$version\] - $today$" CHANGELOG.md; then
  echo "CHANGELOG.md has no \"## [Unreleased]\" heading to release from" >&2
  exit 1
fi

git commit --quiet -am "Release v$version"
cat <<EOF
Created branch $branch with the version bump and changelog.

Next:
  1. Review CHANGELOG.md, amend the commit if needed.
  2. git push -u origin $branch
  3. Open a pull request, wait for CI, merge it.
  4. Back on main: make tag
EOF
