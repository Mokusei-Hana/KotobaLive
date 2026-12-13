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
preview=(--prerelease --latest=false)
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
  resources download "$delta" -p feed.json -p legacy-feed.json --clobber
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
    resources create "$delta" delta-* feed.json legacy-feed.json "${preview[@]}" --title "KotobaLive $RELEASE_TAG update files" \
      --notes "For automatic updates only. [Download KotobaLive](https://github.com/$repo/releases/tag/$RELEASE_TAG)."
  fi
  "$app" create "$RELEASE_TAG" "${assets[@]}" "${flags[@]}" --title "KotobaLive $RELEASE_TAG" --notes-file "../releases/$RELEASE_VERSION.md"
fi

# Only the two channel pointers may change. Update the legacy one once,
# before advancing the resource pointer, so an interrupted migration can retry.
publish_feed() {
  local target=$1 file=feed.json
  if [[ $target == main ]]; then
    mkdir -p legacy
    cp legacy-feed.json legacy/feed.json
    file=legacy/feed.json
  fi
  if "$target" view "$pointer" >/dev/null 2>&1; then
    "$target" download "$pointer" -p feed.json -D "$target"
    node -e 'const read = f => JSON.parse(require(f).payload);
      const prev = read(process.argv[1]), next = read(process.argv[2]);
      if (prev.sequence > next.sequence || (prev.sequence === next.sequence && prev.version !== next.version))
        throw Error("Stale release")' "./$target/feed.json" "./$file"
    "$target" upload "$pointer" "$file" --clobber
  else
    "$target" create "$pointer" "$file" "${preview[@]}" --title "$CHANNEL update feed" --notes "Signed update metadata for KotobaLive"
  fi
}

if [[ $CHANNEL == beta ]]; then
  resources download "$pointer" -p feed.json -D previous
  if [[ $(node -p 'JSON.parse(require("./previous/feed.json").payload).version') == 0.1.3-beta.3 ]]; then
    # Legacy clients automatically fall back to this ZIP when delta files are absent.
    if ! main view "$RELEASE_TAG" >/dev/null 2>&1; then
      resources download "$RELEASE_TAG" -p "$portable" -D bridge
      main create "$RELEASE_TAG" "bridge/$portable" --verify-tag "${preview[@]}" \
        --title "KotobaLive $RELEASE_TAG migration" --notes "[Beta downloads](https://github.com/$RESOURCE_REPO/releases/tag/$RELEASE_TAG)"
    fi
    publish_feed main
  fi
elif ! resources view "$pointer" >/dev/null 2>&1; then
  publish_feed main
fi
publish_feed resources
