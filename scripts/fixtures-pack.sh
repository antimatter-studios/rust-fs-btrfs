#!/usr/bin/env bash
#
# fixtures-pack.sh pack     put the built fixtures in fixtures.tar.gz, and their sums
#                           in fixtures.sha256
# fixtures-pack.sh unpack   put them back in test-disks/; exit 1 unless every one is
#                           there and is what it was
#
# Only what `chore fixtures` builds (test-disks/build-fixtures.sh --artefacts): the
# images and their sidecars git ignores. The committed recipes stay.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
case "${1:-}" in
    pack)
        test-disks/build-fixtures.sh --check >/dev/null
        names="$(test-disks/build-fixtures.sh --artefacts)"
        [ -n "$names" ] || { echo "fixtures-pack.sh: build-fixtures.sh named no artefact" >&2; exit 1; }
        # shellcheck disable=SC2086  # one name per word, none with spaces
        tar --sparse -czf fixtures.tar.gz -C test-disks $names
        # shellcheck disable=SC2086
        (cd test-disks && sha256sum $names) > fixtures.sha256
        ;;
    unpack)
        tar --sparse -xzf fixtures.tar.gz -C test-disks
        [ -s fixtures.sha256 ]
        (cd test-disks && sha256sum --check --strict --quiet ../fixtures.sha256)
        test-disks/build-fixtures.sh --check >/dev/null
        # Everything built here was in the sums, not left by something
        # else: a file the archive did not name is not part of this build.
        while IFS= read -r artefact; do
            awk -v artefact="$artefact" '$2 == artefact { found = 1 } END { exit !found }' fixtures.sha256 ||
                { echo "fixtures-pack.sh: $artefact has no sum" >&2; exit 1; }
        done < <(cd test-disks && git ls-files --others --ignored --exclude-standard -- .)
        ;;
    *) echo "usage: fixtures-pack.sh pack|unpack" >&2; exit 2 ;;
esac
