#!/usr/bin/env bash
# A superseded pull request run's ci-ok ends without waiting for a runner, and
# every other run still reports and fails as before.
#
# A push to a pull request cancels the run before it, and GitHub starts the new
# run only when the old one has ended. Under `if: always()` the old run's ci-ok
# goes on through the cancel, so while it queues for a runner the superseded
# run holds the concurrency group and the newer push's run stays pending with
# no jobs (#996).
#
# The owner decision of 2026-12-31 accepts rust-fs-core ci-gate's one
# superseded-run condition (rust-fs-core#447) for ci-ok:
#
#   !(cancelled() && github.event_name == 'pull_request' && !startsWith(github.event.pull_request.title, 'red:'))
#
# It is false only in a cancelled ordinary pull request run, where GitHub
# concludes ci-ok cancelled (never a passing state for a required check)
# without a runner. It stays true, so ci-ok still reports and fails, whenever
# the run was not itself cancelled: a needed job that failed, was skipped or
# was cancelled, a held-back draft whose pipeline did not run, a cancelled
# `red:` pull request, and every push, merge_group and dispatch run.
#
#   bash tests/scripts/superseded-ci-ok-cancels.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

fail() { echo "FAIL  $*" >&2; exit 1; }

command -v python3 >/dev/null 2>&1 || fail "python3 is required"
python3 -c 'import yaml' 2>/dev/null ||
    fail "the python3 yaml module is required (pip install pyyaml)"

python3 - "$REPO/.github/workflows/ci.yml" <<'PY' || exit 1
import json, os, re, subprocess, sys, yaml

workflow = yaml.safe_load(open(sys.argv[1])) or {}
jobs = workflow.get("jobs") or {}
ci_ok = jobs.get("ci-ok")
if not isinstance(ci_ok, dict):
    sys.exit("FAIL  ci.yml has no ci-ok job")

SUPERSEDED = ("!(cancelled() && github.event_name == 'pull_request' && "
              "!startsWith(github.event.pull_request.title, 'red:'))")
raw = str(ci_ok.get("if", "")).strip()
norm = raw
if norm.startswith("${{") and norm.endswith("}}"):
    norm = norm[3:-2].strip()

problems = []
if norm != SUPERSEDED:
    problems.append(
        f"jobs.ci-ok must carry the owner-approved superseded-run condition "
        f"`if: ${{{{ {SUPERSEDED} }}}}`, not {raw!r}: otherwise a cancelled ordinary "
        "pull request run leaves ci-ok waiting for a runner and holds the concurrency "
        "group against the newer push (#996)")

def lookup(ctx, path):
    for key in path.split("."):
        ctx = ctx.get(key) if isinstance(ctx, dict) else None
    return ctx

def starts_with(s, prefix):
    return str("" if s is None else s).lower().startswith(str(prefix).lower())

def evaluate(expr, ctx):
    py = re.sub(r"\bstartsWith\(", "_sw(", expr)
    py = py.replace("&&", " and ").replace("||", " or ")
    py = re.sub(r"!(?!=)", " not ", py)
    py = re.sub(r"\bgithub((?:\.[A-Za-z_]+)+)", lambda m: "_g(%r)" % m.group(1)[1:], py)
    return eval(py.strip(), {
        "__builtins__": {},
        "_sw": starts_with,
        "_g": lambda p: lookup(ctx, p),
        "cancelled": lambda: bool(ctx.get("cancelled")),
        "always": lambda: True,
    })

def context(event_name, title=None, cancelled=False):
    ctx = {"event_name": event_name, "cancelled": cancelled, "event": {}}
    if title is not None:
        ctx["event"] = {"pull_request": {"title": title}}
    return ctx

TITLE = "the run-end bound is checked"
cases = [
    ("pull_request", TITLE, False, True),
    ("pull_request", TITLE, True, False),
    ("pull_request", "red: " + TITLE, True, True),
    ("pull_request", "RED: " + TITLE, True, True),
    ("pull_request", "reddish: " + TITLE, True, False),
    ("push", None, False, True),
    ("push", None, True, True),
    ("merge_group", None, True, True),
    ("workflow_dispatch", None, True, True),
]
for event_name, title, cancelled, want in cases:
    try:
        got = bool(evaluate(norm, context(event_name, title, cancelled)))
    except Exception as error:
        problems.append(f"jobs.ci-ok condition {raw!r} cannot be evaluated: {error}")
        continue
    if got != want:
        problems.append(
            f"jobs.ci-ok condition {raw!r} is {got} for event={event_name} "
            f"title={title!r} cancelled={cancelled}; it must be {want}")

# The aggregate step itself is unchanged: ci-ok still fails, never skips, when
# a needed job failed, was skipped or was cancelled, or the pipeline did not
# run.
needed = ci_ok.get("needs") or []
steps = [s for s in ci_ok.get("steps") or [] if s.get("name") == "Every job ran and succeeded"]
if len(steps) != 1:
    problems.append("ci-ok has no one step named 'Every job ran and succeeded'")
else:
    step = steps[0]
    full_jobs = str((step.get("env") or {}).get("FULL_JOBS", "[]"))

    def verdict(run, code, results):
        env = dict(os.environ, RUN=run, CODE=code, NEEDS=json.dumps(results),
                   FULL_JOBS=full_jobs)
        done = subprocess.run(["bash", "-e", "-c", step["run"]], env=env, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        return done.returncode, done.stdout

    success = {n: {"result": "success"} for n in needed}
    rc, out = verdict("true", "true", success)
    if rc != 0:
        problems.append(f"ci-ok fails when every needed job succeeded: {out!r}")
    for state in ("failure", "cancelled", "skipped"):
        bad = dict(success)
        bad["unit"] = {"result": state}
        rc, out = verdict("true", "true", bad)
        if rc == 0:
            problems.append(f"ci-ok passes when a needed job was {state}: {out!r}")
    for run in ("", "false", "invalid"):
        rc, out = verdict(run, "true", success)
        if rc == 0:
            problems.append(f"ci-ok passes when the pipeline did not run (RUN={run!r}): {out!r}")

if problems:
    sys.exit("\n".join("FAIL  " + p for p in problems))
PY

echo "superseded ci-ok: a cancelled ordinary pull request's ci-ok ends without a runner; every other run still reports and fails"
