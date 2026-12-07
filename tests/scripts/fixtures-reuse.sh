#!/usr/bin/env bash
#
# fixtures-reuse.sh -- built fixtures are used again only for the same recipe and only
# when every one is whole, and both workflows do it the same way.
#
#   bash tests/scripts/fixtures-reuse.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
passed=0 fails=0
ok()   { passed=$(( passed + 1 )); }
fail() { echo "FAIL  $*" >&2; fails=$(( fails + 1 )); }

tmp="$(mktemp -d "${TMPDIR:-/tmp}/fixtures-reuse.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
RECIPE="scripts/fixtures-pack.sh scripts/vm-setup.sh test-disks/build-fixtures.sh
    test-disks/guest-build-images.sh fs-linux-test-harness.toml"
# The harness follows a moving tag: the workflow resolves it once, and the
# key takes that commit. The sandbox names one, so the key needs no network.
export LINUX_HARNESS_SHA=0123456789abcdef0123456789abcdef01234567
fresh() { # a checkout holding the recipe, and nothing built
    rm -rf "$tmp/co"; mkdir -p "$tmp/co/scripts" "$tmp/co/test-disks" "$tmp/co/src"
    for f in scripts/fixtures-key.sh chores.yml .gitignore $RECIPE; do cp "$REPO/$f" "$tmp/co/$f" || exit 1; done
    git -C "$tmp/co" init -q
}

# --- the key ----------------------------------------------------------------
fresh
key() { bash "$tmp/co/scripts/fixtures-key.sh" 2>/dev/null; }
export FIXTURES_DAY=2026-12-02
first="$(key)"
[[ "$first" =~ ^fixtures-v1-[a-z0-9_]+-2026-W49-[0-9a-f]{64}$ ]] && ok || fail "not a key: $first"
[ "$(bash "$tmp/co/scripts/fixtures-key.sh" --harness-sha)" = "$LINUX_HARNESS_SHA" ] && ok ||
    fail "--harness-sha does not print the harness commit"
touch "$tmp/co/scripts/vm-setup.sh"; echo '// unrelated' > "$tmp/co/src/lib.rs"; echo '# a comment' >> "$tmp/co/chores.yml"
[ "$(key)" = "$first" ] && ok || fail "the key follows more than the recipe"
[ "$(FIXTURES_DAY=2026-12-06 key)" = "$first" ] && ok || fail "the key follows the day"
[ "$(FIXTURES_DAY=2026-12-07 key)" != "$first" ] && ok || fail "the next week has the same key"
case "$(FIXTURES_DAY=2027-01-01 key)" in *-2026-W53-*) ok ;; *) fail "the year's end does not count by ISO week" ;; esac
FIXTURES_DAY=nonsense key >/dev/null && fail "a day that is none is not an error" || ok
for f in $RECIPE; do
    echo '# changed' >> "$tmp/co/$f"
    [ "$(key)" != "$first" ] && ok || fail "$f does not change the key"
    cp "$REPO/$f" "$tmp/co/$f"
    mv "$tmp/co/$f" "$tmp/gone"
    key >/dev/null && fail "no $f is not an error" || ok
    mv "$tmp/gone" "$tmp/co/$f"
done
sed -i.bak 's/^\( *LINUX_HARNESS_REF:\).*/\1 v9.9.9/' "$tmp/co/chores.yml"
[ "$(key)" != "$first" ] && ok || fail "the harness version does not change the key"
sed -i.bak '/LINUX_HARNESS_REF:/d' "$tmp/co/chores.yml"
key >/dev/null && fail "no harness version is not an error" || ok
unset LINUX_HARNESS_SHA
key >/dev/null && fail "a moving tag that cannot be resolved is not an error" || ok
export LINUX_HARNESS_SHA=0123456789abcdef0123456789abcdef01234567

# --- packing and unpacking ----------------------------------------------------
NAMES="$(bash "$REPO/test-disks/build-fixtures.sh" --artefacts)"
count="$(echo $NAMES | wc -w)"
built() { # every artefact a full build makes, as a small file
    local n
    for n in $NAMES; do
        mkdir -p "$tmp/co/test-disks/$(dirname "$n")"
        echo "image $n" > "$tmp/co/test-disks/$n"
    done
}
pack() { bash "$tmp/co/scripts/fixtures-pack.sh" "$1" >/dev/null 2>&1; }
fresh
echo committed > "$tmp/co/test-disks/.gitkeep"
pack pack && fail "nothing built was packed" || ok
built
pack pack && ok || fail "the built images were not packed"
mkdir "$tmp/kept"; cp "$tmp/co/fixtures.tar.gz" "$tmp/co/fixtures.sha256" "$tmp/kept/"
[ "$(wc -l < "$tmp/kept/fixtures.sha256")" -eq "$count" ] && ok || fail "not one sum for each artefact"
grep -q "build-fixtures.sh" "$tmp/kept/fixtures.sha256" && fail "a committed recipe was packed" || ok
again() { fresh; cp "$tmp/kept/fixtures.tar.gz" "$tmp/kept/fixtures.sha256" "$tmp/co/"; }
again; pack unpack && ok || fail "whole fixtures were refused"
[ "$(cat "$tmp/co/test-disks/btrfs-rich.img")" = "image btrfs-rich.img" ] && ok || fail "an image is not what it was"
again; echo half > "$tmp/co/fixtures.tar.gz"; pack unpack && fail "a broken archive was accepted" || ok
again; : > "$tmp/co/fixtures.sha256"; pack unpack && fail "no sums were accepted" || ok
again; rm "$tmp/co/fixtures.sha256"; pack unpack && fail "missing sums were accepted" || ok
again; sed -i.bak '1s/^./Z/' "$tmp/co/fixtures.sha256"; pack unpack && fail "a wrong sum was accepted" || ok
again; sed -i.bak '/btrfs-rich.img$/d' "$tmp/co/fixtures.sha256"; pack unpack && fail "an image without a sum was accepted" || ok
again; echo other > "$tmp/co/test-disks/btrfs-extra.img"; pack unpack && fail "an image from elsewhere was accepted" || ok
fresh; built; rm "$tmp/co/test-disks/btrfs-rich.img"; pack pack && fail "a missing image was packed" || ok

# --- the workflows ------------------------------------------------------------
python3 - "$REPO" <<'PY' && ok || fail "the workflows do not reuse the fixtures safely"
import sys, yaml
root = sys.argv[1]
def steps(path):
    return yaml.safe_load(open(f"{root}/.github/workflows/{path}"))["jobs"]["fixtures"]["steps"]
ci, main = steps("ci.yml"), steps("fixtures-main.yml")
assert ci[:-1] == main and "upload-artifact" in ci[-1]["uses"], "the two fixtures jobs differ"
by = {s.get("name"): s for s in ci}
key = "fixtures-${{ runner.os }}-${{ runner.arch }}-${{ steps.key.outputs.key }}"
assert by["Fixtures built before"]["with"]["key"] == key
assert "restore-keys" not in by["Fixtures built before"]["with"], "only the exact key may be used again"
assert by["Keep them for the other attempts and branches"]["with"]["key"] == key
build = [s for s in ci if s.get("name") in ("Install chore", "chore siblings", "chore fixtures", "Pack the fixtures")]
assert len(build) == 4 and all(s["if"] == "steps.whole.outputs.good != 'true'" for s in build)
assert "fixtures-pack.sh unpack" in by["They are whole"]["run"]
assert "fixtures-pack.sh pack" in by["Pack the fixtures"]["run"]
doc = yaml.safe_load(open(f"{root}/.github/workflows/fixtures-main.yml"))
on = doc.get("on", doc.get(True))
assert on["push"]["branches"] == ["main"] and "pull_request" not in on and "merge_group" not in on
assert len(on["schedule"]) == 1 and on["schedule"][0]["cron"].split()[4] == "1", "once a week, on Monday"
jobs = doc["jobs"]
whole_ci = yaml.safe_load(open(f"{root}/.github/workflows/ci.yml"))
assert jobs["fixtures"]["timeout-minutes"] == whole_ci["jobs"]["fixtures"]["timeout-minutes"]
assert jobs["fixtures"]["if"] == "github.ref == 'refs/heads/main'"
for name, value in doc["env"].items():
    assert whole_ci["env"].get(name) == value, name
assert {"FLTH_SHARED_MEMORY", "CHORE_VERSION", "CI_APT_WRAPPER"} <= set(doc["env"])
assert jobs["gate"]["steps"][0]["run"] == whole_ci["jobs"]["fixtures-gate"]["steps"][0]["run"]
assert "gh cache delete " + key in by["They are whole"]["run"]
for part in ("test-disks/build-fixtures.sh", "test-disks/guest-build-images.sh",
             "scripts/vm-setup.sh", "scripts/fixtures-key.sh", "scripts/fixtures-pack.sh",
             "fs-linux-test-harness.toml", "chores.yml"):
    assert part in on["push"]["paths"], part
PY

[ "$fails" -eq 0 ] || exit 1
echo "fixtures-reuse: all $passed checks passed"
