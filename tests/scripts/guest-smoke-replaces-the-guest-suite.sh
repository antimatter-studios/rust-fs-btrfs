#!/usr/bin/env bash
# The whole suite is not compiled and run inside the guest by CI any more:
# every test `chore test:vm` runs already runs in ci.yml's own jobs, so a
# second in-guest run repeated them. A guest smoke takes its place: the guest
# boots and this repository's guest tooling answers, so the in-guest path
# itself is still noticed when it rots. A `suite-in-vm` job that comes back
# would be a second copy of the suite, so it is asserted gone.
#
#   bash tests/scripts/guest-smoke-replaces-the-guest-suite.sh
set -euo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

python3 - "$REPO" <<'PY'
import sys
from pathlib import Path

import yaml

repo = Path(sys.argv[1])
workflow = yaml.safe_load((repo / ".github/workflows/ci.yml").read_text())
jobs = workflow["jobs"]
assert "suite-in-vm" not in jobs, (
    "ci.yml has jobs.suite-in-vm again: every test it runs already runs in ci.yml's "
    "own jobs, so the guest suite is a developer's own `chore test:vm`"
)
assert "suite-in-vm-gate" not in jobs, "ci.yml has jobs.suite-in-vm-gate again"
assert not (repo / ".github/workflows/guest-suite.yml").exists(), (
    "guest-suite.yml is back: the in-guest suite is a developer's own run, not a job"
)

def runs(job):
    return [step["run"].strip() for step in jobs[job].get("steps", []) if "run" in step]

smoke = jobs["guest-smoke"]
gate = jobs["guest-smoke-gate"]
assert "code == 'true'" in str(smoke.get("if", "")), (
    "jobs.guest-smoke must run on the changes job's path answer, like every VM job"
)
assert "code == 'true'" in str(gate.get("if", "")), (
    "jobs.guest-smoke-gate must run on the changes job's path answer"
)
assert "linux-x64-kvm" in str(gate), "jobs.guest-smoke-gate must pick a KVM runner"
assert "guest-smoke-gate.outputs.runner" in str(smoke.get("runs-on", "")), (
    "jobs.guest-smoke must take its runner from guest-smoke-gate"
)
assert "chore guest-smoke" in runs("guest-smoke"), (
    "jobs.guest-smoke must run `chore guest-smoke`, which boots the guest and "
    "checks its tooling"
)
assert not any("test:vm" in run for run in runs("guest-smoke")), (
    "jobs.guest-smoke must not run `chore test:vm`: the suite runs in ci.yml's "
    "own jobs, and the smoke is the thin check that the in-guest path answers"
)
assert any(
    step.get("uses", "").startswith("antimatter-studios/rust-fs-core/.github/actions/upload-artifact@")
    and step.get("with", {}).get("name") in ("logs-guest-smoke", "logs-${{ github.job }}")
    and "tmp/logs" in step.get("with", {}).get("path", "")
    for step in smoke.get("steps", [])
), "jobs.guest-smoke must keep its logs as the logs-guest-smoke artifact"
assert "guest-smoke" in jobs["ci-ok"]["needs"], (
    "ci-ok must need jobs.guest-smoke, or the smoke gates nothing"
)

smoke_script = (repo / "scripts/guest-smoke.sh").read_text()
for check in (
    '"$HARNESS" up',
    "mkfs.btrfs btrfs btrfstune",
    "losetup",
    "exit 7",
):
    assert check in smoke_script, (
        f"scripts/guest-smoke.sh does not check {check}: the guest's tools, a "
        "writable share, a loop device and a command's exit status are what it "
        "notices rotting"
    )
print("PASS  the guest smoke replaced the in-guest suite in CI")
PY
