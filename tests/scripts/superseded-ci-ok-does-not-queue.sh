#!/usr/bin/env bash
# A superseded run's ci-ok does not wait behind the test jobs for a runner.
#
# A push to a pull request cancels the run before it, and GitHub starts the new
# run only when the old one has ended. A job that outlives a cancel goes on
# through it, so while it waits for a runner the old run holds the concurrency
# group and the new run stays pending with no jobs (#996).
# ci-ok still reports whenever the run was not itself cancelled: a skipped
# required check reads as passing. Its owner-approved superseded-run condition
# (core#447, 2026-12-31) ends a cancelled ordinary pull request's ci-ok without
# a runner; tests/scripts/superseded-ci-ok-cancels.sh holds that condition.
# What the remaining reporting jobs need not do is wait in the self-hosted
# queue the test jobs fill: there it waited up to two hours, where
# run-pipeline, on a GitHub-hosted runner, waited seconds.
#
# So every job that outlives a cancel names a GitHub-hosted runner itself: not
# a self-hosted label, and not an expression, whose answer can be one. This
# does not judge the condition; ci-depth.sh and tests/ci_profile.rs hold ci-ok
# to always() or the exact superseded-run condition.
#
#   bash tests/scripts/superseded-ci-ok-does-not-queue.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

fail() { echo "FAIL  $*" >&2; exit 1; }

command -v python3 >/dev/null 2>&1 || fail "python3 is required"
python3 -c 'import yaml' 2>/dev/null ||
    fail "the python3 yaml module is required (pip install pyyaml)"

python3 - "$REPO/.github/workflows/ci.yml" <<'PY' || exit 1
import copy, re, sys, yaml

jobs = (yaml.safe_load(open(sys.argv[1])) or {}).get("jobs") or {}
if "ci-ok" not in jobs:
    sys.exit("FAIL  ci.yml has no ci-ok job")

HOSTED = re.compile(r"ubuntu-(latest|\d+\.\d+)(-arm)?")

def problems(jobs):
    found = []
    for name, job in jobs.items():
        if name != "ci-ok" and not re.search(r"\balways\(\s*\)", str(job.get("if", "")), re.I):
            continue
        runner = job.get("runs-on")
        if not isinstance(runner, str) or not HOSTED.fullmatch(runner):
            found.append("jobs.%s outlives a cancel and runs on %r, not a GitHub-hosted label: "
                         "queued there, a superseded run holds up the newer push's run" % (name, runner))
    return found

# The check itself is checked first: a hosted ci-ok passes, and each runner that
# can put it in the self-hosted queue is refused, as is a second such job.
control = copy.deepcopy(jobs)
control["ci-ok"]["runs-on"] = "ubuntu-latest"
control = {n: j for n, j in control.items() if n == "ci-ok" or "always()" not in str(j.get("if", ""))}
if problems(control):
    sys.exit("FAIL  the check refuses a hosted ci-ok: %s" % problems(control))
for runner in ("homelab-linux-x64", "antimatter-vps-gate", ["self-hosted", "linux"], None,
               "${{ needs.ci-ok-gate.outputs.runner || 'ubuntu-latest' }}"):
    for name in ("ci-ok", "late"):
        broken = copy.deepcopy(control)
        broken.setdefault(name, {"if": "(x) && always()"})["runs-on"] = runner
        if len(problems(broken)) != 1:
            sys.exit("FAIL  the check accepts %s on %r" % (name, runner))

found = problems(jobs)
if found:
    sys.exit("\n".join("FAIL  " + p for p in found))
PY

echo "superseded runs: every job that outlives a cancel names a GitHub-hosted runner"
