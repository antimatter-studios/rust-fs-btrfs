#!/usr/bin/env bash
#
# fixture-cache-keeps-artefacts.sh — the fixtures cache keeps every artefact
# the build makes, and the two scripts it must not.
#
# THE FAILURE THIS GUARDS AGAINST HAS HAPPENED HERE. ci.yml restores and saves
# the built images through actions/cache, and its list was four flat patterns —
# `test-disks/*.img` and three sidecars. The build had meanwhile moved 80 of its
# 186 artefacts into a family directory (`dirtylog/`, `scrub/`, `cli/`…) and
# added 16 more as `.super` or `.txt`, so the kept set held 90 of them. A job
# that hit the key packed those 90 into the `fixtures` artifact and every job
# that downloaded it failed: #942's aarch64 job named 96 missing images at
# tests/fixtures_present.rs:87, and the layers tests that read them after it.
# The same list is why #935's rebuild did not put `test-disks/cli/` in the set.
#
# So what the cache names has to be what the builder says, at any depth and in
# any sidecar extension; the two scripts checked in under test-disks/ have to be
# left out, because a prefix-key hit would restore an older build-fixtures.sh
# over this tree's, and the manifest would then be the old one; and every cache
# step has to name the same list, because a restore that covers less than the
# save drops the rest silently.
#
# The artefact list is the builder's own answer, and the match is the glob
# actions/cache applies (@actions/glob: `**` crosses directories, `*` and `?` do
# not, and a leading `!` excludes).
#
#   bash tests/scripts/fixture-cache-keeps-artefacts.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

command -v python3 >/dev/null \
    || { echo "not ok python3 is required (the workflows are read with yaml)" >&2; exit 1; }

python3 - "$REPO" <<'PY'
import subprocess
import sys

import yaml

repo = sys.argv[1]
fails = 0


def ok(message):
    print(f"ok {message}")


def fail(message):
    global fails
    fails += 1
    print(f"not ok {message}", file=sys.stderr)


def compiled(pattern):
    import re

    pieces = ["^"]
    i = 0
    while i < len(pattern):
        if pattern[i] == "*":
            if pattern[i:i + 2] == "**":
                pieces.append(".*")
                i += 2
                continue
            pieces.append("[^/]*")
        elif pattern[i] == "?":
            pieces.append("[^/]")
        else:
            pieces.append(re.escape(pattern[i]))
        i += 1
    pieces.append("$")
    return re.compile("".join(pieces))


def kept(patterns, path):
    includes = [compiled(p) for p in patterns if not p.startswith("!")]
    excludes = [compiled(p[1:]) for p in patterns if p.startswith("!")]
    return any(p.match(path) for p in includes) and not any(p.match(path) for p in excludes)


build = f"{repo}/test-disks/build-fixtures.sh"
out = subprocess.run(["bash", build, "--artefacts"], capture_output=True, text=True)
if out.returncode != 0:
    fail(f"{build} --artefacts failed: {out.stderr.strip()}")
    sys.exit(1)
artefacts = ["test-disks/" + name for name in out.stdout.split()]
if len(artefacts) < 50:
    fail(f"the builder named only {len(artefacts)} artefacts, which is the wrong question")
    sys.exit(1)

# --- what the workflows cache ----------------------------------------------
steps = []
for name in ("ci.yml", "fixtures-cache.yml"):
    with open(f"{repo}/.github/workflows/{name}") as handle:
        doc = yaml.safe_load(handle) or {}
    if name == "fixtures-cache.yml":
        main = "github.ref == 'refs/heads/main'"
        cold_build = f"{main} || github.event_name == 'workflow_dispatch'"
        if "workflow_dispatch" not in doc[True]:  # PyYAML reads the key "on" as true.
            fail(f"{name}: the cold build must be dispatchable")
        jobs = doc["jobs"]
        for job in ("save-gate", "save"):
            if jobs[job].get("if") != cold_build:
                fail(f"{name}: {job} must allow a manual cold build on any branch")
    for job, body in (doc.get("jobs") or {}).items():
        for step in (body or {}).get("steps") or []:
            if not str(step.get("uses", "")).startswith("actions/cache"):
                continue
            path = str((step.get("with") or {}).get("path", ""))
            if "test-disks" not in path:
                continue
            if name == "fixtures-cache.yml" and step.get("if") != main:
                fail(f"{name}: only main may publish the cold fixtures cache")
            patterns = [line.strip() for line in path.splitlines() if line.strip()]
            steps.append((f"{name}: {job} / {step.get('name')}", patterns))

if len(steps) != 3:
    fail(f"{len(steps)} steps cache test-disks/, where the restore, the save and the weekly save are three")
    for where, patterns in steps:
        print(f"    {where}: {patterns}", file=sys.stderr)
else:
    ok(f"the three steps that cache test-disks/ are found ({', '.join(w.split(' / ')[0] for w, _ in steps)})")

if not steps:
    sys.exit(1)

# --- one list, the same everywhere ---------------------------------------
first_where, first = steps[0]
same = True
for where, patterns in steps[1:]:
    if patterns != first:
        same = False
        fail(f"{where} names {patterns}, where {first_where} names {first}")
if same:
    ok("the restore, the save and the weekly save name one list")

# --- every artefact kept, both scripts left out ----------------------------
dropped = [name for name in artefacts if not kept(first, name)]
if dropped:
    fail(f"{len(dropped)} of the {len(artefacts)} artefacts are not kept by {first}: "
         + "\n    ".join(dropped))
else:
    ok(f"every one of the {len(artefacts)} artefacts is kept")

scripts = ["test-disks/build-fixtures.sh", "test-disks/guest-build-images.sh"]
restored = [name for name in scripts if kept(first, name)]
if restored:
    fail(f"a hit would restore {restored} over this tree's, so the manifest would be the old one")
else:
    ok("the two checked-in scripts under test-disks/ are left out")

# --- the check refuses the list that dropped them, before it is trusted ----
flat = ["test-disks/*.img", "test-disks/*.superdump", "test-disks/*.manifest", "test-disks/*.compression"]
refused = [name for name in artefacts if not kept(flat, name)]
if refused:
    ok(f"the flat list that lost #942's fixtures is refused, naming {len(refused)} of them")
else:
    fail("the flat list that lost #942's fixtures passes, so this check proves nothing")

sys.exit(1 if fails else 0)
PY

status=$?
if [ "$status" -ne 0 ]; then
    echo "FAIL  the fixtures cache does not keep what the fixture build makes" >&2
    exit 1
fi
echo "PASS  the fixtures cache keeps every artefact the build makes, and not the build's scripts"
