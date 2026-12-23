#!/bin/sh
# Adds a builder's release to a folder that is a checkout of its branch `dist`, which OpenKumite's package manager reads:
#   sh publish.sh NAME.builder DIR
# index.json has the releases; each file is there under its SHA-256. A version published once never changes.
set -eu
file=$1 dir=$2
about=$(unzip -p "$file" manifest.json)
sha=$( (sha256sum "$file" 2>/dev/null || shasum -a 256 "$file") | cut -d' ' -f1)
size=$(wc -c < "$file" | tr -d ' ')
[ -f "$dir/index.json" ] || echo "$about" | jq '{id, releases: []}' > "$dir/index.json"
echo "$about" | jq -e --slurpfile index "$dir/index.json" '.id == $index[0].id' > /dev/null || { echo "$dir is another builder's" >&2; exit 1; }
new=$(echo "$about" | jq --arg sha "$sha" --argjson size "$size" '{version, api, sha256: $sha, size: $size, games: [.games[].name]}')
old=$(jq -r --argjson new "$new" '.releases[] | select(.version == $new.version) | .sha256' "$dir/index.json")
if [ -n "$old" ]; then
  [ "$old" = "$sha" ] && { echo "published already"; exit 0; }
  echo "version $(echo "$new" | jq -r .version) is published with another file: raise the version" >&2
  exit 1
fi
cp "$file" "$dir/$sha.builder"
jq --argjson new "$new" '.releases = [$new] + .releases' "$dir/index.json" > "$dir/index.new"
mv "$dir/index.new" "$dir/index.json"
