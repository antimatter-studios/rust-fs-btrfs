#!/usr/bin/env bash
# Guest jobs select QEMU explicitly and the retired box tooling stays out.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

if git grep -n -i vagrant -- .github chores.yml scripts fs-linux-test-harness.toml; then
    echo "not ok CI and host setup must use the QEMU engine" >&2
    exit 1
else
    status=$?
    [ "$status" -eq 1 ] || exit "$status"
fi

python3 - <<'PYTEST'
import re
from pathlib import Path

import yaml


workflows = Path(".github/workflows")
harness_ref = yaml.safe_load(Path("chores.yml").read_text())["vars"]["LINUX_HARNESS_REF"]
assert re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", harness_ref), "the harness must pin a release"
virtiofsd_action = "antimatter-studios/fs-linux-test-harness/.github/actions/install-virtiofsd@"
assert not (workflows / "box-cache.yml").exists(), "the box cache workflow must stay retired"

# Keep checking host setup in every existing guest job, and check engine
# selection in any new job using the harness's Linux setup script.
required = {
    "ci.yml": {"hole-prealloc", "fixtures", "test", "test-kernel-new", "guest-smoke"},
    "dirtylog-fixtures.yml": {"dirtylog"},
    "dirtylog-research.yml": {"research"},
    "fixtures-cache.yml": {"save"},
}
guest_jobs = set()
for path in sorted(workflows.glob("*.y*ml")):
    workflow = yaml.safe_load(path.read_text())
    for name, job in workflow["jobs"].items():
        steps = job.get("steps", [])
        if not any("fs-linux-test-harness/scripts/ci-setup-linux.sh" in step.get("run", "")
                   for step in steps):
            continue
        guest_jobs.add((path.name, name))
        engine = {**workflow.get("env", {}), **job.get("env", {})}.get("FLTH_ENGINE")
        assert engine == "qemu", f"{path}: {name} must set FLTH_ENGINE=qemu"
        installs = [step["uses"] for step in steps if step.get("uses", "").startswith(virtiofsd_action)]
        assert installs == [virtiofsd_action + harness_ref], (
            f"{path}: {name} must install virtiofsd from {harness_ref}"
        )
        for step in steps:
            assert step.get("env", {}).get("FLTH_ENGINE", engine) == engine, (
                f"{path}: {name}: {step.get('name', step.get('id', 'step'))} overrides FLTH_ENGINE"
            )

missing = {(workflow, job) for workflow, jobs in required.items() for job in jobs} - guest_jobs
assert not missing, f"guest jobs missing harness host setup: {sorted(missing)}"
print(f"ok all {len(guest_jobs)} guest jobs set FLTH_ENGINE=qemu and run harness host setup")
PYTEST
