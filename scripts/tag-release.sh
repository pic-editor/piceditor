#!/bin/sh
# Tags the release on main after the release pull request was merged. The tag
# comes from the version in Cargo.toml, so the two always match.
#
# Usage: scripts/tag-release.sh [--push]
set -eu

branch=$(git rev-parse --abbrev-ref HEAD)
if [ "$branch" != "main" ]; then
  echo "switch to main first (you're on $branch)" >&2
  exit 1
fi
if ! git diff --quiet || ! git diff --cached --quiet; then
  echo "the working tree has uncommitted changes" >&2
  exit 1
fi

git fetch --quiet --tags origin main
if [ "$(git rev-parse HEAD)" != "$(git rev-parse origin/main)" ]; then
  echo "main isn't the same as origin/main; run: git pull --ff-only" >&2
  exit 1
fi

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
tag="v$version"
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
  echo "$tag already exists. Bump the version with: make release-prep VERSION=x.y.z" >&2
  exit 1
fi
if ! grep -q "^## \[$version\]" CHANGELOG.md; then
  echo "CHANGELOG.md has no section for $version (make release-prep adds it)" >&2
  exit 1
fi

git tag -a "$tag" -m "$tag"
echo "Created $tag on $(git rev-parse --short HEAD)."
if [ "${1:-}" = "--push" ]; then
  git push origin "$tag"
  echo "Pushed $tag; the Release workflow is building it."
else
  echo "Publish it with: git push origin $tag   (or: make tag PUSH=1)"
fi
