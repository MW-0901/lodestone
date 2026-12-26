#!/bin/sh
# Adds this version of LodestoneLib to the `maven` branch, where robot projects download it from.
# Nobody edits that branch by hand. Pushes to `origin`, so release.yml is what runs this.
set -eu
cd "$(dirname "$0")/../.."
version=$(tools/ci/version.sh)
site=vendordep/build/site
json=LodestoneLib.json

[ ! -e "$site" ] || { echo "$site is in the way. Remove it first." >&2; exit 1; }
if [ -n "$(git ls-remote --heads origin maven)" ]; then
    git fetch -q --depth 1 origin maven
    git worktree add -q --detach "$site" FETCH_HEAD
else
    git worktree add -q --orphan -b maven "$site"
fi

if ls -d "$site"/io/github/*/*/"$version" > /dev/null 2>&1; then
    echo "LodestoneLib $version is already published. A published version never changes."
    exit 0
fi
before=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$site/$json" 2> /dev/null || true)
(cd vendordep && ./gradlew --no-daemon publish)

# A pre-release doesn't become what everyone gets, once there's a finished version
pre() { case "$1" in *-*) true ;; *) false ;; esac; }
if [ -n "$before" ] && ! pre "$before" && pre "$version"; then
    git -C "$site" checkout -q -- "$json"
fi

cat > "$site/README.md" <<'EOF'
Built files of LodestoneLib, Lodestone's library for robot code. Each release adds its version here.
How to use it: https://github.com/MW-0901/lodestone/blob/main/vendordep/README.md
EOF
git -C "$site" add -A
git -C "$site" commit -q -m "LodestoneLib $version"
git -C "$site" push -q origin HEAD:refs/heads/maven
echo "Published LodestoneLib $version"
