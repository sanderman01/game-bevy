#!/usr/bin/env bash
# Fails the build when a crate depends on a layer above it.
# The graph this enforces is in docs/design/crate-layout.md.
set -euo pipefail

fail=0

# check <crate> <forbidden crates, regex alternation>
check() {
    local crate="$1" forbidden="$2" deps found
    # Default features on, so the tree is the widest first-party graph the crate can have: a
    # violation hidden behind a default feature still fails the check.
    # The tree is captured before the grep runs: with both in one pipeline, the `|| true`
    # for grep's legitimate no-match exit would also swallow a `cargo tree` failure.
    deps=$(cargo tree -p "$crate" -e normal,build --prefix none \
        | awk 'NR > 1 { print $1 }' \
        | sort -u)
    found=$(printf '%s\n' "$deps" | grep -xE "$forbidden" || true)
    if [ -n "$found" ]; then
        echo "layer violation: $crate depends on:" >&2
        echo "$found" | sed 's/^/  /' >&2
        fail=1
    fi
}

# Network crates the engine and the editor could plausibly pick up. Neither may: the engine is in
# every build, shipping included, and the editor reaches the side channel only through commands.
network='bevy_remote|reqwest|hyper|tokio|rmcp'
# big_space is an add-on: only the two crates that integrate it may name it, so a game without it
# has it neither in its build nor in its `Cargo.lock`. The core reaches it through
# `ename_engine::spatial`.
grids='big_space|ename_big_space|ename_editor_big_space'
# `ename_engine` may depend on the asset crates below it, and must not name anything above.
check ename_engine "ename_editor|example_game_lib|$grids|$network"
check ename_big_space "ename_editor|ename_editor_big_space|ename_remote|ename_mcp|example_.*|$network"
# The bottom of the asset stack. `ename_asset_vfs` is the leaf: the filesystem seam and the
# archive mounts, naming nothing first-party.
check ename_asset_vfs 'ename_.*'
# `ename_asset_alias` owns the alias, the `.alias` and `_alias_rules.toml` schema, and the walk
# over them. The filesystem seam below it is the only first-party crate it may name.
check ename_asset_alias 'ename_asset_package|ename_asset_content|ename_engine|ename_editor|example_game_lib|ename_remote|ename_mcp|ename_xtask'
# `ename_asset_package` owns packages, load order, and the fold that turns an ordered scan into
# one index, all on top of that same walk, so the alias leaf is the only first-party crate it
# may name.
check ename_asset_package 'ename_asset_content|ename_engine|ename_editor|example_game_lib|ename_remote|ename_mcp'
# The glue may name both asset crates and nothing above it.
check ename_asset_content 'ename_engine|ename_editor|example_game_lib'
check ename_editor "example_game_lib|ename_remote|$grids|$network"
check ename_editor_big_space "ename_remote|ename_mcp|example_.*|$network"
check example_game_lib 'ename_editor|ename_editor_big_space'
check ename_remote "ename_editor|example_game_lib|$grids"
# The sidecar is a separate process. A first-party dependency here would mean it had started
# linking the engine it is supposed to talk to over a socket.
check ename_mcp 'ename_.*|big_space'
# Per-user directories, shared by the engine and `ename_xtask`: a leaf with no first-party deps.
check ename_application 'ename_.*|example_.*|bevy|bevy_.*'
# The disk cache: per-user directories are the only first-party crate it may name, and no Bevy,
# so tools and crates below the engine can use it.
check ename_filesystem_cache 'ename_engine|ename_editor|ename_remote|ename_mcp|ename_xtask|ename_storage|ename_asset_.*|example_.*|bevy|bevy_.*'
# User storage: a leaf with no first-party deps, so a crate below the engine (the content scan,
# for the load order file) can use it too.
check ename_storage 'ename_.*|example_.*'
# The tooling binary. It reads the asset crates with StdVfs and must never link the renderer,
# the editor, the game, or `ename_asset_content` (which always links Bevy) -- if it did,
# `cargo xtask ename_check` would rebuild half the engine.
check ename_xtask 'ename_asset_content|ename_engine|ename_editor|example_game_lib|ename_remote|ename_mcp|bevy|bevy_.*'
# `example_game_editor_bin` is the top of the graph -- it links the editor and `ename_remote` on
# purpose -- so there is nothing above it to forbid and no check for it here.
# The minimal binary is the one that has to stay clean: it must never name the editor, and never
# `ename_remote`, which is unauthenticated write access to the world.
check example_game_bin 'ename_editor|ename_editor_big_space|ename_remote'

exit "$fail"
