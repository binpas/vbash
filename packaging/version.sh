#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Prints VBASH_VERSION=... for $GITHUB_ENV: the app's Cargo.toml version for a release tag vX.Y.Z (which must
# match it), else that version with -dev.<commit>. Run from the repository's top.
set -euo pipefail
version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)
case ${GITHUB_REF:-} in
    refs/tags/v*)
        tag=${GITHUB_REF#refs/tags/v}
        if [ "$tag" != "$version" ]; then
            echo "The tag v$tag does not match the version $version in crates/app/Cargo.toml" >&2
            exit 1
        fi ;;
    *) version=$version-dev.$(git rev-parse --short HEAD) ;;
esac
echo "VBASH_VERSION=$version"
