#!/usr/bin/env bash
#
# ci-outcomes-kept.sh — EVERY JOB THAT LISTS ITS TESTS' OUTCOMES KEEPS THE LIST.
#
# A job that runs `scripts/test-outcomes.py list` writes
# tmp/logs/<tier>-outcomes.tsv, the only record of which tests ran and how.
# The tier logs it travels with are kept for seven days, and run
# 46017702011's lists were deleted that way before any disk fix was compared
# against them (#848). So each such job must also upload
# tmp/logs/*-outcomes.tsv on its own, `if: always()`, for at least 90 days.
#
# The check is proven to refuse before it is trusted: a job with no such
# upload, one kept for seven days and one that runs only on success are each
# refused, and a correct one is accepted.
#
#   bash tests/scripts/ci-outcomes-kept.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORKFLOW="$REPO/.github/workflows/ci.yml"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

python3 -c 'import yaml' 2>/dev/null \
    || { echo "not ok python3's yaml module is required (pip install pyyaml)" >&2; exit 1; }

work="$(mktemp -d "${TMPDIR:-/tmp}/outcomes-kept.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# check WORKFLOW -> prints "listing <n>" then one line per job that lists
# outcomes and does not keep them; exits 1 if there is any.
check() {
    python3 - "$1" <<'PY'
import sys, yaml

jobs = (yaml.safe_load(open(sys.argv[1])) or {}).get("jobs") or {}
listing, missing = 0, []
for name, job in jobs.items():
    steps = (job or {}).get("steps") or []
    if not any("test-outcomes.py list" in str(s.get("run", "")) for s in steps):
        continue
    listing += 1
    kept = False
    for s in steps:
        if not str(s.get("uses", "")).startswith("antimatter-studios/rust-fs-core/.github/actions/upload-artifact@"):
            continue
        cond = str(s.get("if", "")).replace("${{", "").replace("}}", "").strip()
        w = s.get("with") or {}
        try:
            days = int(w.get("retention-days", 0))
        except ValueError:
            days = 0
        if (cond == "always()" and "tmp/logs/*-outcomes.tsv" in str(w.get("path", "")).split()
                and days >= 90):
            kept = True
    if not kept:
        missing.append(name)
print(f"listing {listing}")
for name in missing:
    print(name)
sys.exit(1 if missing else 0)
PY
}

# --- The real workflow. ------------------------------------------------------
out="$(check "$WORKFLOW")"; status=$?
listing="$(echo "$out" | sed -n 's/^listing //p')"
if [ "$status" -eq 0 ] && [ "${listing:-0}" -ge 5 ]; then
    ok "all $listing jobs that list outcomes keep tmp/logs/*-outcomes.tsv for 90 days"
else
    fail "jobs listing outcomes: ${listing:-0} (at least 5); not kept: $(echo "$out" | sed 1d | tr '\n' ' ')"
fi

# --- The check refuses what it exists to refuse. ----------------------------
write() {
    cat > "$work/$1.yml" <<EOF
on: pull_request
jobs:
  test:
    runs-on: ubuntu-24.04
    steps:
      - run: python3 scripts/test-outcomes.py list tmp/logs/unit.log tmp/logs/unit-outcomes.tsv
      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        if: always()
        with:
          path: tmp/logs/
          retention-days: 7
$2
EOF
}
write none ''
write short '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        if: always()
        with:
          path: tmp/logs/*-outcomes.tsv
          retention-days: 7'
write on-success '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        with:
          path: tmp/logs/*-outcomes.tsv
          retention-days: 90'
write direct '      - uses: actions/upload-artifact@v4
        if: always()
        with:
          path: tmp/logs/*-outcomes.tsv
          retention-days: 90'
write good '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        if: ${{ always() }}
        with:
          path: tmp/logs/*-outcomes.tsv
          retention-days: 90'

refused=""
for shape in none short on-success direct; do
    check "$work/$shape.yml" >/dev/null && fail "an outcome upload that is '$shape' is refused"
    refused="$refused $shape"
done
if check "$work/good.yml" >/dev/null; then
    ok "refuses:$refused; accepts if: always() for 90 days"
else
    fail "an outcome upload with if: always() for 90 days is accepted"
fi

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails outcome-list retention violation(s)" >&2
    exit 1
fi
echo "PASS  every job that lists outcomes keeps them"
