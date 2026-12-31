#!/usr/bin/env bash
# Keep the Linux CI tier commands and chore prove in step: prove runs
# rust-fs-core's shared scripts/prove.sh in place, with no copy here.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 - <<'PY'
from pathlib import Path
import re
import shlex
import sys

try:
    import yaml
except ImportError:
    sys.exit("prove coverage needs PyYAML (install python3-yaml or pyyaml)")

tasks = yaml.safe_load(Path("chores.yml").read_text())["tasks"]
jobs = yaml.safe_load(Path(".github/workflows/ci.yml").read_text())["jobs"]
runner = "bash ../rust-fs-core/scripts/prove.sh "
chore = re.compile(r'(?:^|[;&|]\s*|\s)(?:[~./\w-]*/)?chore[ \t]+([\w:-]+)')
nested_chore = re.compile(r'"\{\{\.CHORE_EXE\}\}"[ \t]+([\w:-]+)')
raw_tier = re.compile(
    r'(?:^|\s)((?:cargo\s+(?:\+\S+\s+)?(?:test|check|fmt|clippy|build|doc|run|nextest)'
    r'|(?:[.\w/-]+/)?scripts/(?:tier|test[\w-]*)\.sh)\b[^;&|]*)'
)


def shell_lines(command):
    return [
        line.strip() for line in command.replace("\\\n", " ").splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]


def tier_commands(command):
    return {" ".join(match.split())
            for line in shell_lines(command) for match in raw_tier.findall(line)}


calls = [cmd for cmd in tasks.get("prove", {}).get("cmds", [])
         if isinstance(cmd, str) and cmd.startswith(runner)]
if len(calls) != 1:
    sys.exit("prove must call the shared runner once")
if Path("scripts/prove.sh").exists():
    sys.exit("scripts/prove.sh is rust-fs-core's; run it in place and remove the in-repo copy")

args = iter(shlex.split(calls[0][len(runner):]))
excluded, listed = set(), set()
for arg in args:
    if arg == "--not-covered":
        name, _, reason = next(args, "").partition(": ")
        if listed or not name or not reason:
            sys.exit("prove must name its exclusions and reasons before its tiers")
        excluded.add(name)
    else:
        listed.add(arg)
if not listed or listed - tasks.keys():
    sys.exit(f"prove must list existing tasks (unknown: {sorted(listed - tasks.keys())})")

# CI runs these commands independently. Require their own entry even when
# the whole-suite task also runs them, since that task can fail early.
reached, local_tiers = set(listed), set()
for task in listed:
    for cmd in tasks[task].get("cmds", []):
        if isinstance(cmd, dict) and "task" in cmd:
            if task == "test:staged-cli":
                reached.add(cmd["task"])
            continue
        command = cmd["cmd"] if isinstance(cmd, dict) else cmd
        local_tiers.update(tier_commands(command))
        if task == "test:staged-cli":
            reached.update(nested_chore.findall(command))

gaps = []
for name, job in jobs.items():
    # run-pipeline decides whether a run does the work and checks nothing in
    # the tree; tests/ci_profile.rs runs its decide step for every event, and
    # prove has no work to mirror.
    if name == "run-pipeline":
        continue
    steps = [step.get("run", "") for step in job.get("steps", [])]
    labels = str(job.get("runs-on", ""))
    gate = re.search(r"needs\.([\w-]+)\.outputs\.runner", labels)
    if gate:
        labels += " " + " ".join(
            step.get("run", "") for step in jobs[gate[1]].get("steps", [])
        )
    if re.search(r"\b(?:macos|windows)-", labels):
        if name not in excluded:
            gaps.append(f"job {name}: list it as --not-covered with a reason")
        continue

    required = {task for step in steps for line in shell_lines(step)
                for task in chore.findall(line)} - {"siblings"}
    raw = {command for step in steps for command in tier_commands(step)}
    # CI also validates the logs after its test tasks finish. The focused
    # hole-prealloc job has its floor in the same step as the tier command.
    if name != "hole-prealloc":
        raw = {command for command in raw
               if not command.split()[0].endswith(("/test-floor.sh", "/test-suite-floors.sh"))}
    for command in sorted((required - reached) | (raw - local_tiers)):
        gaps.append(f"job {name}: prove does not run {command}")

    omissions = set()
    if name.endswith("-gate") and any(step.startswith("runner-gate pick ") for step in steps):
        omissions.add("*-gate")
    elif name in {"changes", "ci-ok"} or re.search(r"\blinux-arm64\b", labels):
        omissions.add(name)
    if any("scripts/soak-timing-guards.sh" in step for step in steps):
        omissions.add(f"{name} soak")
    if any("scripts/package-cli.sh" in step for step in steps):
        omissions.add(f"{name} packaging")
    for omission in sorted(omissions - excluded):
        gaps.append(f"job {name}: list {omission!r} as --not-covered with a reason")
    if not (required or raw or omissions):
        gaps.append(f"job {name}: no matching Linux tier or documented omission")

if gaps:
    sys.exit("\n".join(gaps))
print("PASS  prove covers the Linux CI tiers")
PY
