#!/usr/bin/env bash
# Run from release-dist after signing. Keep credentials scoped to their repository.
set -euo pipefail
: "${RESOURCE_TOKEN:?Missing KOTOBA_RESOURCES_TOKEN}"
resources() { GH_TOKEN="$RESOURCE_TOKEN" gh release "$@" -R "$RESOURCE_REPO"; }
main() { gh release "$@" -R "$GITHUB_REPOSITORY"; }

sha256sum --check SHA256SUMS.txt
portable="KotobaLive_${RELEASE_VERSION}_x64-portable.zip"
assets=("KotobaLive_${RELEASE_VERSION}_x64-setup.exe" "$portable" SHA256SUMS.txt)
delta="delta-$RELEASE_TAG"
pointer="updates-$CHANNEL"
preview=(--target main --prerelease --latest=false)
app=main
repo=$GITHUB_REPOSITORY
flags=(--latest --verify-tag)
if [[ $CHANNEL == beta ]]; then
  app=resources
  repo=$RESOURCE_REPO
  flags=("${preview[@]}")
fi

if "$app" view "$RELEASE_TAG" >/dev/null 2>&1; then
  # Never point clients at a rebuild's hashes on retry.
  resources download "$delta" -p feed.json --clobber
else
  cuda="cuda-v$(node -p 'require("./feed-payload.json").files.find(f=>f.kind==="cuda").version')"
  mkdir component
  sha256sum "$CUDA_ASSET" > component/SHA256SUMS.txt
  if resources view "$cuda" >/dev/null 2>&1; then
    resources download "$cuda" -p SHA256SUMS.txt -D published
    cmp published/SHA256SUMS.txt component/SHA256SUMS.txt
  else
    resources create "$cuda" "$CUDA_ASSET" component/SHA256SUMS.txt "${preview[@]}" \
      --title "KotobaLive $cuda" --notes "Shared CUDA component for Windows x64."
  fi
  if resources view "$delta" >/dev/null 2>&1; then
    resources download "$delta" -p feed.json -D published
    cmp published/feed.json feed.json
  else
    resources create "$delta" delta-* feed.json "${preview[@]}" --title "KotobaLive $RELEASE_TAG update files" \
      --notes "For automatic updates only. [Download KotobaLive](https://github.com/$repo/releases/tag/$RELEASE_TAG)."
  fi
  "$app" create "$RELEASE_TAG" "${assets[@]}" "${flags[@]}" --title "KotobaLive $RELEASE_TAG" --notes-file "../releases/$RELEASE_VERSION.md"
fi

# Legacy Beta clients need a one-time manual upgrade. Keep all feeds in Resources.
if resources view "$pointer" >/dev/null 2>&1; then
  resources download "$pointer" -p feed.json -D previous
  node -e 'const read = f => JSON.parse(require(f).payload);
    const prev = read("./previous/feed.json"), next = read("./feed.json");
    if (prev.sequence > next.sequence || (prev.sequence === next.sequence && prev.version !== next.version))
      throw Error("Stale release")'
  resources upload "$pointer" feed.json --clobber
else
  resources create "$pointer" feed.json "${preview[@]}" --title "$CHANNEL update feed" --notes "Signed update metadata for KotobaLive"
fi
