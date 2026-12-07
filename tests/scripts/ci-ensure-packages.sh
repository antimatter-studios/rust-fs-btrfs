#!/usr/bin/env bash
#
# ci-ensure-packages.sh  every workflow installs its runner's packages through
#                        scripts/ci-ensure-packages.sh, with the escalation that
#                        runner needs, and that script installs only what is
#                        missing
#
# The script is rust-fs-core's, copied in like every driver's: one package
# database check, one apt call and one place a mirror failure is forgiven. A
# workflow that reaches for apt-get itself is the drift this test refuses, and
# so is a step that does not pass its escalation through `--via`.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
helper=scripts/ci-ensure-packages.sh

# Every step that installs packages, by workflow and job. The default package
# list is the one the repository's own ci-ensure-build-packages.sh installed
# when it was called with no arguments; the unit job's shell guards and ci-ok
# name their own.
python3 - "$repo/.github/workflows" "$helper" <<'PY'
from pathlib import Path
import re
import sys
import yaml

workflows, helper = Path(sys.argv[1]), sys.argv[2]
default = 'build-essential curl jq'
affected = {
    "ci.yml": {
        "changes": default,
        "unit": default,
        "hole-prealloc": default,
        "fixtures": default,
        "test": default,
        "test-arm64": default,
        "test-kernel-new": default,
        "guest-smoke": default,
        "cli": default,
        "semver": default,
        "ci-ok": 'jq',
    },
    "dirtylog-fixtures.yml": {"dirtylog": default},
    "fuzz.yml": {"fuzz": default},
    "release.yml": {"test": default, "publish": default},
}

def command(packages):
    return f'bash {helper} --via "$CI_APT_WRAPPER" {packages}'

errors = []
steps = 0
for filename, jobs in affected.items():
    workflow = yaml.load((workflows / filename).read_text(), Loader=yaml.BaseLoader)
    env = workflow.get("env") or {}
    # The escalation itself is the runner's, not this test's: what it
    # checks is that the workflow names one, and the step decides where.
    if not env.get("CI_APT_WRAPPER"):
        errors.append(f"{filename}: env must name the escalation (CI_APT_WRAPPER)")
    for job, packages in jobs.items():
        definition = workflow["jobs"][job]
        # One step per job, except the unit job's shell guards, which
        # install their own packages beside the C toolchain.
        installs = [step for step in definition["steps"]
                    if step.get("run", "").startswith(f"bash {helper}")]
        expected = command(packages)
        matching = [step for step in installs if step["run"] == expected]
        if len(matching) != 1:
            errors.append(f"{filename}:{job}: expected {expected}")
            continue
        steps += 1
        # The step-level guard is core's: the package database is the
        # runner image's, so a hosted image installs nothing here. The unit
        # job's shell guards run everywhere and say so by having no `if`.
        guard = matching[0].get("if")
        if guard != "runner.environment == 'self-hosted'" and job != "unit":
            errors.append(f"{filename}:{job}: the install must keep the self-hosted guard")
        checkouts = [step for step in definition["steps"][:definition["steps"].index(matching[0])]
                     if step.get("uses", "").startswith("actions/checkout@") and "if" not in step]
        if not checkouts:
            errors.append(f"{filename}:{job}: package setup needs a checkout first")
        if job == "ci-ok":
            if not any(
                checkout.get("with", {}).get("sparse-checkout", "").strip() == helper
                and checkout["with"].get("sparse-checkout-cone-mode") == "false"
                for checkout in checkouts
            ):
                errors.append(f"{filename}:{job}: sparse checkout must include {helper}")
            permissions = definition.get("permissions", workflow.get("permissions", {}))
            if not isinstance(permissions, dict) or permissions.get("contents") != "read":
                errors.append(f"{filename}:{job}: checkout requires contents: read")
    if filename == "dirtylog-fixtures.yml":
        if helper not in workflow["on"]["pull_request"]["paths"]:
            errors.append(f"{filename}: pull_request paths must include {helper}")

lint = [step for step in yaml.load((workflows / "ci.yml").read_text(), Loader=yaml.BaseLoader)["jobs"]["unit"]["steps"]
        if step.get("name") == "Shell guard prerequisites"]
if len(lint) != 1 or lint[0].get("run") != command("ripgrep python3-yaml procps") or "if" in lint[0]:
    errors.append(f"ci.yml:unit: the shell guards need ripgrep, python3-yaml and procps from {helper}")
elif lint:
    steps += 1

# A workflow that installs beside the script is the drift this test exists
# for, wherever it is.
for path in sorted(workflows.glob("*.y*ml")):
    workflow = yaml.load(path.read_text(), Loader=yaml.BaseLoader)
    for job, definition in workflow["jobs"].items():
        for step in definition.get("steps", []):
            if re.search(r"\bapt(?:-get)?\s(?:.*\s)?(?:update|install)\b", step.get("run", "")):
                errors.append(f"{path.name}:{job}: package setup must use {helper}")
if errors:
    sys.exit("\n".join(errors))
assert steps == 16, steps
print(f"ok {steps} workflow steps use {helper} with the escalation the runner needs")
PY

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export PATH="$work:$PATH" CALLS="$work/calls"

cat > "$work/dpkg-query" <<'STUB'
#!/usr/bin/env bash
set -eu
[[ "$1" == -W && "$2" == '-f=${db:Status-Status}' ]] || exit 99
echo "query $3" >> "$CALLS"
case "$3" in
    build-essential) [[ "${METAPACKAGE_MISSING:-}" != yes ]] || exit 1; printf installed ;;
    libc6-dev) [[ "${LIBC_DEV_MISSING:-}" != yes ]] || exit 1; printf installed ;;
    gcc|g++|make) printf installed ;;
    jq) printf '%s' "${JQ_STATUS:-installed}" ;;
    absent) exit 1 ;;
    partial) printf unpacked ;;
    *) printf installed ;;
esac
STUB
cat > "$work/with-privileges" <<'STUB'
#!/usr/bin/env bash
exec "$@"
STUB
cat > "$work/apt-get" <<'STUB'
#!/usr/bin/env bash
set -eu
echo "apt-get $*" >> "$CALLS"
[[ "$1 $2" == '-o Acquire::Retries=3' ]] || exit 99
case "$3" in
    update) exit "${UPDATE_RESULT:-0}" ;;
    install)
        [[ "${DEBIAN_FRONTEND:-}" == noninteractive ]] || exit 99
        exit "${INSTALL_RESULT:-0}"
        ;;
    *) exit 99 ;;
esac
STUB
chmod +x "$work/dpkg-query" "$work/with-privileges" "$work/apt-get"

check() {
    local expected_status="$1" expected_calls="$2" actual_status=0
    shift 2
    : > "$CALLS"
    bash "$repo/$helper" "$@" 2>"$work/stderr" || actual_status=$?
    if [[ "$actual_status" != "$expected_status" || "$(cat "$CALLS")" != "$expected_calls" ]]; then
        printf 'FAIL  package setup for %s returned %s and ran:\n' "$*" "$actual_status" >&2
        cat "$CALLS" "$work/stderr" >&2
        exit 1
    fi
}

export RUNNER_OS=Linux
for runner in github-hosted self-hosted; do
    RUNNER_ENVIRONMENT="$runner" check 0 $'query perl\nquery build-essential' perl build-essential
    RUNNER_ENVIRONMENT="$runner" check 0 \
        $'query perl\nquery absent\nquery ripgrep\napt-get -o Acquire::Retries=3 update\napt-get -o Acquire::Retries=3 install -y --no-install-recommends absent' \
        perl absent ripgrep
done
toolchain_queries=$'query build-essential\nquery gcc\nquery g++\nquery make\nquery libc6-dev'
RUNNER_ENVIRONMENT=github-hosted METAPACKAGE_MISSING=yes check 0 "$toolchain_queries" build-essential
RUNNER_ENVIRONMENT=self-hosted METAPACKAGE_MISSING=yes LIBC_DEV_MISSING=yes check 0 \
    "$toolchain_queries"$'\napt-get -o Acquire::Retries=3 update\napt-get -o Acquire::Retries=3 install -y --no-install-recommends build-essential' build-essential
check 0 $'query absent\nquery partial\napt-get -o Acquire::Retries=3 update\napt-get -o Acquire::Retries=3 install -y --no-install-recommends absent partial' \
    --via with-privileges absent partial
# A source that cannot be reached fails the update, not the job.
UPDATE_RESULT=100 check 0 $'query absent\napt-get -o Acquire::Retries=3 update\napt-get -o Acquire::Retries=3 install -y --no-install-recommends absent' absent
grep -q "^::warning::apt-get update failed" "$work/stderr"
UPDATE_RESULT=100 INSTALL_RESULT=43 check 43 $'query absent\napt-get -o Acquire::Retries=3 update\napt-get -o Acquire::Retries=3 install -y --no-install-recommends absent' absent
INSTALL_RESULT=43 check 43 $'query partial\napt-get -o Acquire::Retries=3 update\napt-get -o Acquire::Retries=3 install -y --no-install-recommends partial' partial
# The workflow's package list, split the way the shell splits it: nothing is
# installed when every one of them is already there.
check 0 $'query build-essential\nquery curl\nquery jq' build-essential curl jq
JQ_STATUS=unpacked check 0 $'query jq\napt-get -o Acquire::Retries=3 update\napt-get -o Acquire::Retries=3 install -y --no-install-recommends jq' \
    --via with-privileges jq
echo "ok ci-ensure-packages: 12 helper cases and the workflows that call it"
