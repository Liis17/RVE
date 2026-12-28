#!/usr/bin/env bash
# Shares compiled third-party crates between worktrees through one cache
# directory (RVE_BUILD_CACHE, same volume as the worktree). Run it before the
# first build in a worktree and again after a successful build: one call pulls
# units missing in build/ and pushes units missing in the cache.
#
# A unit is build/<package>/<hash>/ (the build-dir layout of Cargo 1.100+).
# Compiled files in its out/ are hardlinked, so they take disk space once; a unit
# rebuilt with other inputs gets a new hash and a new local file. Workspace crates
# and incremental data are never shared: Cargo rebuilds them per checkout anyway.
set -euo pipefail
export LC_ALL=C

cache=${RVE_BUILD_CACHE:-}
if [ -z "$cache" ]; then
    echo "RVE_BUILD_CACHE is not set; skipping build cache sync"
    exit 0
fi

root=$(cd "$(dirname "$0")/.." && pwd)
build=$root/build
workspace=$(cd "$root" && cargo tree --workspace --depth 0 --prefix none --offline |
    awk 'NF { print $1 }' | sort -u)

# list PROFILE_DIR: its units as sorted <package>/<hash> lines.
list() {
    (cd "$1/build" && ls -d */*/fingerprint 2>/dev/null) | sed 's|/fingerprint$||' | sort
}

# sync SRC DST: add third-party units that DST does not have yet.
sync() {
    local src=$1 dst=$2 profile from to new
    for profile in "$src"/*/; do
        [ -d "${profile}build" ] || continue
        profile=$(basename "$profile")
        from=$src/$profile/build
        to=$dst/$profile/build
        mkdir -p "$to"

        new=$(comm -23 <(list "$src/$profile") <(list "$dst/$profile") |
            awk -F/ 'NR == FNR { skip[$0] = 1; next } !($1 in skip)' <(echo "$workspace") -)
        [ -n "$new" ] || continue

        # A unit with run/ is a build script run: its out/ is OUT_DIR, which the
        # script rewrites in place, so it is copied like the small Cargo files,
        # with mtimes kept. Fingerprints go last: they mark the unit as complete.
        (
            cd "$from"
            compiled=() runs=() fingerprints=()
            for unit in $new; do
                if [ -d "$unit/run" ]; then
                    runs+=("$unit/run")
                    [ ! -d "$unit/out" ] || runs+=("$unit/out")
                elif [ -d "$unit/out" ]; then
                    compiled+=("$unit/out")
                fi
                fingerprints+=("$unit/fingerprint")
            done
            copy() { # copy CP_FLAGS PATH...
                local flags=$1
                shift
                [ $# -eq 0 ] || printf '%s\n' "$@" | xargs -d '\n' cp "$flags" --parents -t "$to"
            }
            copy -alf "${compiled[@]}"
            copy -af "${runs[@]}"
            copy -af "${fingerprints[@]}"
        )
        echo "$profile: $(echo "$new" | wc -l) units -> $dst"
    done
}

mkdir -p "$cache" "$build"
sync "$cache" "$build"
sync "$build" "$cache"
