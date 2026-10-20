#!/usr/bin/env bash
# Publishes a GitLab release for $CI_COMMIT_TAG: uploads the files to the project's generic
# package registry and creates the release with links to them. Re-running on a tag that
# already has a release changes nothing, so published assets stay immutable.
#
# Usage: .gitlab/release.sh <package name> <title> <notes file> <files...>
set -euo pipefail

package=$1 title=$2 notes=$3
shift 3

api="$CI_API_V4_URL/projects/$CI_PROJECT_ID"
version=${CI_COMMIT_TAG#v}
registry="$api/packages/generic/$package/$version"

if curl --silent --fail -o /dev/null -H "JOB-TOKEN: $CI_JOB_TOKEN" "$api/releases/$CI_COMMIT_TAG"; then
	echo "Release $CI_COMMIT_TAG already exists; keeping its assets."
	exit 0
fi

links=()
for file in "$@"; do
	name=$(basename "$file")
	curl --fail-with-body --silent --show-error -H "JOB-TOKEN: $CI_JOB_TOKEN" --upload-file "$file" "$registry/$name" >/dev/null
	links+=("$name")
	echo "Uploaded $name"
done

python3 - "$title" "$notes" "$registry" "${links[@]}" >release.json <<'PY'
import json, os, sys
title, notes, registry, *names = sys.argv[1:]
print(json.dumps({
    "tag_name": os.environ["CI_COMMIT_TAG"],
    "name": title,
    "description": open(notes).read() if notes != "-" else "",
    "assets": {"links": [
        {"name": name, "url": f"{registry}/{name}", "direct_asset_path": f"/{name}", "link_type": "package"}
        for name in names
    ]},
}))
PY

curl --fail-with-body --silent --show-error -X POST -H "JOB-TOKEN: $CI_JOB_TOKEN" -H "Content-Type: application/json" \
	--data @release.json "$api/releases" >/dev/null
echo "Published $title"
