#!/usr/bin/env bash
# install-hooks.sh — install the pre-push guard for this clone.
#
#   scripts/install-hooks.sh
#
# The hook runs the same guard the `test:scripts` tier runs, so a
# `suite-in-vm` job that comes back is refused before the branch reaches
# origin. It is a local hook: a clone that never runs this script still
# sees the merge gate, which is `ci-ok` needing the guard's `test:scripts`.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
GIT_DIR="$(git -C "$REPO" rev-parse --git-dir)"
HOOK="$GIT_DIR/hooks/pre-push"

if [ -e "$HOOK" ]; then
    echo "install-hooks: $HOOK already exists; not overwriting it." >&2
    exit 1
fi

cat > "$HOOK" <<'HOOK'
#!/usr/bin/env bash
# Installed by scripts/install-hooks.sh.
set -euo pipefail
repo="$(git rev-parse --show-toplevel)"
bash "$repo/tests/scripts/guest-smoke-replaces-the-guest-suite.sh"
HOOK
chmod +x "$HOOK"
echo "install-hooks: installed $HOOK"
