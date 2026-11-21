#!/bin/bash
# SPDX-FileCopyrightText: The halogenOS Project
# SPDX-License-Identifier: Apache-2.0

# Builds static siso and ckati from the devshell flake, at the revisions locked
# in its flake.lock, and commits every binary that changed into the prebuilts
# project for it.

set -euo pipefail

TOP="${TOP:?source build/envsetup.sh first}"
devshell="$TOP/external/xos/devshell"

# One row per prebuilt: the Nix system for the platform directory of the
# destination, the devshell package, the prebuilts project, the destination in
# that project and the argument that makes the program print its version.
prebuilts=(
    "x86_64-linux siso prebuilts/siso linux-x86/siso version"
    "x86_64-linux kati-static prebuilts/build-tools linux-x86/bin/ckati --version"
)

# Exits unless each project given is on the branch that the manifest names for
# it, because the next repo sync drops commits made anywhere else.
function require_manifest_branches() {
    local revisions project revision branch
    revisions=$(cd "$TOP" && repo forall "$@" -c 'echo "$REPO_PATH $REPO_RREV"')
    while read -r project revision; do
        branch=$(git -C "$TOP/$project" symbolic-ref --quiet --short HEAD || :)
        if [ "$branch" != "${revision#refs/heads/}" ]; then
            echo "$project has to be on branch ${revision#refs/heads/}, its revision in the manifest." >&2
            exit 1
        fi
    done <<< "$revisions"
}

# Copies the file $1 to $2. A different file at $2 is replaced by renaming a new
# file over it, which leaves a process running the old file unharmed. An
# identical file is not written.
function place_file() {
    local source="$1" destination="$2" copy
    if cmp --silent "$source" "$destination"; then
        return
    fi
    copy=$(mktemp "$destination.XXXXXX")
    cp "$source" "$copy"
    chmod 755 "$copy"
    mv "$copy" "$destination"
}

function update_prebuilt() {
    local system package project destination version_query
    read -r system package project destination version_query <<< "$1"
    local attribute="$devshell#packages.$system.$package"
    local revision program out version_answer
    revision=$(nix eval --raw "$attribute.src.rev")
    program=$(nix eval --raw "$attribute.meta.mainProgram")
    out=$(nix build --no-link --print-out-paths "$attribute")
    version_answer=$("$out/bin/$program" "$version_query")
    place_file "$out/bin/$program" "$TOP/$project/$destination"
    if git -C "$TOP/$project" diff --quiet HEAD -- "$destination"; then
        echo "$project/$destination already contains $program $revision"
        return
    fi
    git -C "$TOP/$project" commit -m "$program: update to $revision" \
        --trailer "Test: $program $version_query printed ${version_answer%%$'\n'*}" \
        --trailer "Category: build-infra" -- "$destination"
}

projects=()
for row in "${prebuilts[@]}"; do
    read -r _ _ project _ <<< "$row"
    projects+=("$project")
done
require_manifest_branches "${projects[@]}"
for row in "${prebuilts[@]}"; do
    update_prebuilt "$row"
done
