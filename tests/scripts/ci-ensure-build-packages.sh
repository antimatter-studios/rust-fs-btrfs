#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
helper=scripts/ci-ensure-build-packages.sh

# Accept a workflow directory so the guard can be run on the old inline steps.
python3 - "${1:-$repo/.github/workflows}" "$helper" <<'PY'
from pathlib import Path
import sys
import yaml

workflows, helper = Path(sys.argv[1]), sys.argv[2]
affected = {
    "ci.yml": ("changes", "unit", "hole-prealloc", "fixtures", "test",
               "test-arm64", "test-kernel-new", "suite-in-vm", "cli", "semver", "ci-ok"),
    "dirtylog-fixtures.yml": ("dirtylog",),
    "fuzz.yml": ("fuzz",),
    "release.yml": ("test", "publish"),
}

errors = []
for filename, jobs in affected.items():
    workflow = yaml.load((workflows / filename).read_text(), Loader=yaml.BaseLoader)
    for job in jobs:
        definition = workflow["jobs"][job]
        steps = definition["steps"]
        setup = [step for step in steps
                 if step.get("name") in ("Packages the hosted image has", "Ensure build packages")]
        command = f"bash {helper} jq" if job == "ci-ok" else f"bash {helper}"
        condition = "runner.environment == 'self-hosted'"
        if len(setup) != 1 or setup[0].get("run") != command or setup[0].get("if") != condition:
            errors.append(f"{filename}:{job}: expected {command} with runner condition {condition!r}")
            continue
        checkouts = [step for step in steps[:steps.index(setup[0])]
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
    if filename == "dirtylog-fixtures.yml" and helper not in workflow["on"]["pull_request"]["paths"]:
        errors.append(f"{filename}: pull_request paths must include {helper}")
if errors:
    sys.exit("\n".join(errors))
PY

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export PATH="$work:$PATH" CALLS="$work/calls"

cat >"$work/dpkg-query" <<'STUB'
#!/usr/bin/env bash
set -eu
[[ "$#" == 3 && "$1" == -W && "$2" == '-f=${db:Status-Status}' ]]
printf 'query %s\n' "$3" >>"$CALLS"
case "$3" in
    build-essential) printf '%s' "${BUILD_STATUS:-installed}" ;;
    gcc|g++|make) printf '%s' installed ;;
    libc6-dev) [[ "${LIBC_MISSING:-0}" == 0 ]] && printf '%s' installed ;;
    curl) [[ "${CURL_MISSING:-0}" == 0 ]] && printf '%s' installed ;;
    jq) printf '%s' "${JQ_STATUS:-installed}" ;;
    *) exit 99 ;;
esac
STUB
cat >"$work/sudo" <<'STUB'
#!/usr/bin/env bash
set -eu
printf '%s\n' "$*" >>"$CALLS"
case "$1 $2" in
    'apt-get update') exit "${UPDATE_RESULT:-0}" ;;
    'apt-get install') exit "${INSTALL_RESULT:-0}" ;;
    *) exit 99 ;;
esac
STUB
chmod +x "$work"/{dpkg-query,sudo}

queries=$'query build-essential\nquery curl\nquery jq'
toolchain_queries=$'query build-essential\nquery gcc\nquery g++\nquery make\nquery libc6-dev\nquery curl\nquery jq'
update='apt-get update -o APT::Update::Error-Mode=any'
packages=()
check() {
    local expected_status="$1" expected_calls="$2" status=0
    shift 2
    : >"$CALLS"
    env RUNNER_OS=Linux RUNNER_ENVIRONMENT=self-hosted \
        "$@" bash "$repo/$helper" "${packages[@]}" || status=$?
    if [[ "$status" != "$expected_status" || "$(cat "$CALLS")" != "$expected_calls" ]]; then
        printf 'Expected status %s and calls:\n%s\nGot status %s and calls:\n' \
            "$expected_status" "$expected_calls" "$status" >&2
        cat "$CALLS" >&2
        return 1
    fi
}

check 0 "$queries"
check 0 "$toolchain_queries" RUNNER_ENVIRONMENT=github-hosted BUILD_STATUS=config-files
check 0 "$toolchain_queries"$'\n'"$update"$'\napt-get install -y build-essential' \
    BUILD_STATUS=config-files LIBC_MISSING=1
check 0 "$queries"$'\n'"$update"$'\napt-get install -y jq' \
    RUNNER_ENVIRONMENT=github-hosted JQ_STATUS=unpacked
check 0 "$toolchain_queries"$'\n'"$update"$'\napt-get install -y build-essential curl' \
    BUILD_STATUS=config-files LIBC_MISSING=1 CURL_MISSING=1
check 42 "$queries"$'\n'"$update" CURL_MISSING=1 UPDATE_RESULT=42
check 43 "$queries"$'\n'"$update"$'\napt-get install -y curl' CURL_MISSING=1 INSTALL_RESULT=43

packages=(jq)
check 0 'query jq' RUNNER_ENVIRONMENT=github-hosted
check 0 'query jq'$'\n'"$update"$'\napt-get install -y jq' JQ_STATUS=unpacked

echo "ok ci-ensure-build-packages: 15 workflow steps and 9 helper cases"
