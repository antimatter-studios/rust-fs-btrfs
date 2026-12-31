#!/usr/bin/env bash
# Exercise the workflow's run-pipeline gate, actual planner and aggregate,
# without a VM or fixtures.
set -euo pipefail
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
python3 - "$repo/.github/workflows/ci.yml" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import yaml

doc = yaml.safe_load(Path(sys.argv[1]).read_text())
events = doc.get("on", doc.get(True))
assert {"pull_request", "merge_group", "workflow_dispatch"} <= set(events)
pr = events.get("pull_request") or {}
assert not pr.get("branches"), "all stack bases need PR checks"
want_types = ["opened", "synchronize", "reopened", "ready_for_review",
              "converted_to_draft", "labeled", "unlabeled"]
types = pr.get("types") or []
for event in want_types:
    assert event in types, f"pull_request.types is missing {event}: {types}"
jobs = doc["jobs"]

RUN_PIPELINE = "run-pipeline"
RUN = "needs.run-pipeline.outputs.run == 'true'"
PIPELINE_LABEL = "run-pipeline:true"

# One job decides once whether the run does the work. It must run on every
# event, with no condition and no dependency, and publish its answer.
gate = jobs.get(RUN_PIPELINE)
assert gate is not None, f"ci.yml has no {RUN_PIPELINE} job"
assert "if" not in gate and not gate.get("needs"), (
    f"jobs.{RUN_PIPELINE} must run on every event, with no if and no needs"
)
assert "steps.decide.outputs.run" in str((gate.get("outputs") or {}).get("run", "")), (
    f"jobs.{RUN_PIPELINE} must publish outputs.run from its decide step"
)
decide_step = next((s for s in gate.get("steps", []) if s.get("id") == "decide"), None)
assert decide_step is not None, f"jobs.{RUN_PIPELINE} has no decide step"
decide_script = decide_step.get("run", "")
gate_text = json.dumps(gate)
assert f"'{PIPELINE_LABEL}'" in gate_text, (
    f"jobs.{RUN_PIPELINE} does not read the {PIPELINE_LABEL} label"
)

def decide(event, draft, labelled):
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "output"
        summary = Path(tmp) / "summary"
        out.write_text("")
        summary.write_text("")
        env = dict(os.environ, EVENT=event, DRAFT=draft, LABELLED=labelled,
                   GITHUB_OUTPUT=str(out), GITHUB_STEP_SUMMARY=str(summary))
        r = subprocess.run(["bash", "-e", "-c", decide_script], env=env,
                           capture_output=True, text=True)
        assert r.returncode == 0, (event, draft, labelled, r.stderr)
        lines = [l[4:] for l in out.read_text().splitlines() if l.startswith("run=")]
        return lines[-1] if lines else ""

for event, draft, label, want in [
    ("pull_request", "true", "false", "false"),
    ("pull_request", "true", "true", "true"),
    ("pull_request", "false", "false", "true"),
    ("push", "", "false", "true"),
    ("merge_group", "", "false", "true"),
    ("workflow_dispatch", "", "false", "true"),
]:
    got = decide(event, draft, label)
    assert got == want, (
        f"{RUN_PIPELINE} says run={got} for event={event} draft={draft} label={label}; "
        f"it should say {want}"
    )

def needs_of(job):
    n = job.get("needs", [])
    return [n] if isinstance(n, str) else list(n)

# Every other job except the aggregate needs run-pipeline and is gated on its
# answer. The aggregate always runs and reads the answer itself.
for name, job in jobs.items():
    if name == RUN_PIPELINE:
        continue
    needs = needs_of(job)
    condition = str(job.get("if", ""))
    if name == "ci-ok":
        superseded = ("!(cancelled() && github.event_name == 'pull_request' && "
                      "!startsWith(github.event.pull_request.title, 'red:'))")
        normalized = condition.strip()
        if normalized.startswith("${{") and normalized.endswith("}}"):
            normalized = normalized[3:-2].strip()
        assert normalized in ("always()", superseded), (
            f"jobs.ci-ok must carry if: always() or, exactly, if: ${{{{ {superseded} }}}}, "
            f"not {condition!r}: a draft's required check must be red, never skipped"
        )
        assert RUN_PIPELINE in needs, f"jobs.ci-ok must need {RUN_PIPELINE}"
        aggregate_text = json.dumps(job)
        assert "needs.run-pipeline.outputs.run" in aggregate_text, (
            "jobs.ci-ok must read needs.run-pipeline.outputs.run and fail when the "
            "pipeline did not run"
        )
        assert "github.event.pull_request.draft" not in condition, (
            "jobs.ci-ok is skipped on a draft; a skipped required check reads as passing"
        )
        continue
    assert RUN_PIPELINE in needs, f"jobs.{name} must need {RUN_PIPELINE}"
    compact = "".join(condition.split())
    run_compact = "".join(RUN.split())
    gated = compact == run_compact or compact.startswith(f"({run_compact})&&")
    assert gated, (
        f"jobs.{name} must carry if: {RUN} (or ({RUN}) && ...), not {condition!r}"
    )

planner_step = next(s for s in jobs["changes"]["steps"] if s.get("id") == "c")
planner = planner_step["run"]
# GitHub sets every declared step variable, empty when its expression is, so
# the planner runs here with exactly the declared names and nothing inherited.
planner_env = {k: "" for k in planner_step.get("env", {})}
assert {"EVENT", "REF", "PR_BASE", "PR_HEAD", "MQ_BASE", "MQ_HEAD",
        "PUSH_BEFORE", "PUSH_AFTER"} <= set(planner_env), planner_env
aggregate = next(s for s in jobs["ci-ok"]["steps"] if "NEEDS" in s.get("env", {}))
assert {"NEEDS", "CODE", "RUN"} <= set(aggregate.get("env", {})), (
    "the ci-ok aggregate step must receive NEEDS, CODE and RUN"
)
full = set(json.loads(aggregate["env"]["FULL_JOBS"]))
assert full <= set(jobs), "the aggregate must not exempt nonexistent jobs"
assert set(jobs["ci-ok"]["needs"]) == set(jobs) - {"ci-ok"}

# Derive every intentionally skipped job from the dependency graph. A new
# full job must be declared, and a quick job must never receive an exemption.
def without_run(condition):
    if condition is None:
        return None
    if condition == RUN:
        return None
    prefix = f"({RUN}) && ("
    if condition.startswith(prefix) and condition.endswith(")"):
        return condition[len(prefix):-1]
    return condition

expected = {n for n, j in jobs.items()
            if without_run(j.get("if")) == "needs.changes.outputs.code == 'true'"}
while True:
    expanded = set(expected)
    for name, job in jobs.items():
        needs = needs_of(job)
        if name not in ("ci-ok", "ci-ok-gate", RUN_PIPELINE) and set(needs) & expected:
            expanded.add(name)
    if expanded == expected:
        break
    expected = expanded
assert full == expected, (full, expected)

def plan(cwd, event, ref, **declared):
    # Only declared step variables may be set; the rest stay empty as on GitHub.
    assert set(declared) <= set(planner_env), declared
    output = Path(cwd) / "output"
    output.unlink(missing_ok=True)
    env = {k: v for k, v in os.environ.items() if k not in planner_env}
    env.update(planner_env, EVENT=event, REF=ref, GITHUB_OUTPUT=str(output), **declared)
    result = subprocess.run(["bash", "-c", planner], cwd=cwd, env=env,
                            capture_output=True, text=True)
    assert result.returncode == 0, (event, declared, result.stderr)
    return output.read_text().splitlines()

# A change it cannot diff runs everything: a tag, a dispatch, a push whose
# before is all zeroes, and an event the planner has never heard of.
core = Path(sys.argv[1]).parents[2].parent / "rust-fs-core" / "scripts" / "code-changed.sh"
assert core.is_file(), f"{core} missing: run `chore siblings` first"

with tempfile.TemporaryDirectory() as tmp:
    for event, ref, declared, decision in [
        ("workflow_dispatch", "refs/heads/ci/oracle-red", {}, "true"),
        ("push", "refs/heads/main", {}, "true"),
        ("push", "refs/heads/main", {"PUSH_BEFORE": "0" * 40, "PUSH_AFTER": "1" * 40}, "true"),
        ("push", "refs/tags/v1.0.0", {}, "true"),
        ("unexpected", "", {}, "true"),
    ]:
        assert plan(tmp, event, ref, **declared) == ["code=" + decision], (event, ref, declared)

# A real change: a temporary repository with a documentation commit and a
# code commit, beside the real rust-fs-core sibling the step reads as
# ../rust-fs-core, so the planner diffs actual base and head SHAs.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp) / "repo"
    work.mkdir()
    (Path(tmp) / "rust-fs-core").symlink_to(core.parents[1], target_is_directory=True)
    git_env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
                   GIT_AUTHOR_NAME="ci-depth", GIT_AUTHOR_EMAIL="ci-depth@invalid",
                   GIT_COMMITTER_NAME="ci-depth", GIT_COMMITTER_EMAIL="ci-depth@invalid")

    def commit(path, text):
        (work / path).parent.mkdir(parents=True, exist_ok=True)
        (work / path).write_text(text)
        for args in (["add", path], ["commit", "-qm", path]):
            subprocess.run(["git", *args], cwd=work, env=git_env, check=True)
        return subprocess.run(["git", "rev-parse", "HEAD"], cwd=work, env=git_env,
                              check=True, capture_output=True, text=True).stdout.strip()

    subprocess.run(["git", "init", "-q", str(work)], env=git_env, check=True)
    base = commit("src/lib.rs", "// base\n")
    docs = commit("README.md", "docs\n")
    licence = commit("LICENSE", "licence\n")
    code = commit("src/lib.rs", "// changed\n")

    def pr(pr_base, pr_head):
        assert plan(work, "pull_request", "refs/pull/1/merge",
                    PR_BASE=pr_base, PR_HEAD=pr_head) == \
            ["code=" + decision], (pr_base, pr_head, decision)
        diff = subprocess.run(["git", "diff", "--name-only", f"{pr_base}...{pr_head}"],
                              cwd=work, env=git_env, check=True,
                              capture_output=True, text=True).stdout.splitlines()
        assert (work / "changed.txt").read_text().splitlines() == diff, (pr_base, pr_head)

    # A documentation-only diff skips the pipeline, a code one runs it.
    decision = "false"
    pr(base, docs)
    pr(docs, licence)
    pr(base, licence)
    decision = "true"
    pr(docs, code)
    pr(base, code)

    queue = "refs/heads/gh-readonly-queue/main/pr-1"
    for mq_base, mq_head, decision in [
        (base, docs, "false"),
        (docs, code, "true"),
    ]:
        assert plan(work, "merge_group", queue, MQ_BASE=mq_base, MQ_HEAD=mq_head) == \
            ["code=" + decision], (mq_base, mq_head)

def verdict(run, code, results):
    env = dict(os.environ, RUN=run, CODE=code, NEEDS=json.dumps(results),
               FULL_JOBS=json.dumps(sorted(full)))
    return subprocess.run(["bash", "-c", aggregate["run"]], env=env,
                          capture_output=True, text=True)

success = {n: {"result": "success"} for n in jobs["ci-ok"]["needs"]}
for run in ["", "false", "invalid"]:
    result = verdict(run, "true", success)
    assert result.returncode != 0, (
        f"RUN={run!r} must fail ci-ok, so a draft without {PIPELINE_LABEL} is red, "
        "never skipped"
    )
    text = result.stdout + result.stderr
    assert "draft" in text and PIPELINE_LABEL in text, (
        f"RUN={run!r} must name why: a draft without {PIPELINE_LABEL}; it said: {text}"
    )
for code in ["", "invalid"]:
    assert verdict("true", code, success).returncode != 0, "a missing decision must fail closed"
for code, results in [
    ("true", success),
    ("false", {n: {"result": "skipped" if n in full else "success"} for n in success}),
]:
    result = verdict("true", code, results)
    assert result.returncode == 0, result.stdout + result.stderr
for name in success:
    for state in ["failure", "cancelled", "skipped"]:
        bad = dict(success)
        bad[name] = {"result": state}
        assert verdict("true", "true", bad).returncode != 0, ("full", name, state)
        if name in full and state == "skipped":
            continue
        quick = {n: {"result": "skipped" if n in full else "success"} for n in success}
        quick[name] = {"result": state}
        assert verdict("true", "false", quick).returncode != 0, ("quick", name, state)
print("ci-depth: run-pipeline decision, event planning, and aggregate failure cases passed")
PY
