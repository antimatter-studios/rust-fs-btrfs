#!/usr/bin/env python3
"""Every test a cargo test log ran, by name, with its outcome.

    test-outcomes.py list LOG [OUT]      write `name<TAB>outcome`, sorted
    test-outcomes.py compare BASE NEW    list added, removed and changed tests

A count says how many tests passed, not which. Two runs with the same count
can still differ: one test lost and another gained, or a pass that became an
ignore. This list names every one, so two runs can be compared test by test.

A name is the test's target as cargo's `Running` line gives it, without the
build hash, then `::`, then libtest's test name:

    tests/kernel_readback.rs::reads_back             ok
    unittests src/lib.rs::tests::reads_a_leaf            ok
    Doc-tests crate::src/lib.rs - open (line 12)      ok

The target is part of the name because two test files may hold tests of the
same name. The outcome is libtest's word: `ok`, `FAILED` or `ignored`.

`list` fails, writing nothing, when the log does not account for itself: a
target whose `running N tests` disagrees with the outcomes found under it,
a test that has two outcomes, or a log with no tests at all. A list that
quietly missed a line would hide exactly the change it exists to show.
The split main target must match the test listing taken before splitting.

`compare` exits 0 only when both lists hold the same names with the same
outcomes, and prints each difference otherwise.
"""
import hashlib
import re
import sys
from collections import Counter

ANSI = re.compile(r"\x1b\[[0-9;]*m")
RUNNING = re.compile(r"^\s+Running (.+?)(?: \([^()]*\))?$")
DOCTESTS = re.compile(r"^\s+(Doc-tests \S+)$")
COUNT = re.compile(r"^running (\d+) tests?$")
OUTCOME = re.compile(r"^test (.+) \.\.\. (ok|FAILED|ignored)(?:, .*)?$")
MAIN = "tests/main.rs"
SPLIT = re.compile(r"^test-outcomes: split tests/main\.rs expects (\d+) ([0-9a-f]{64})$")
LIST_COUNT = re.compile(r"^(\d+) tests?, 0 benchmarks?$")


def fingerprint(names):
    ordered = sorted(names)
    digest = hashlib.sha256("".join(f"{name}\n" for name in ordered).encode()).hexdigest()
    return len(ordered), digest


def expect_main(listing):
    names = []
    expected = None
    for raw in listing:
        line = ANSI.sub("", raw.rstrip("\n"))
        if line.endswith(": test"):
            names.append(line.removesuffix(": test"))
        match = LIST_COUNT.fullmatch(line)
        if match:
            if expected is not None:
                raise SystemExit("test-outcomes: multiple test listings for the split target")
            expected = int(match.group(1))
    count, digest = fingerprint(set(names))
    if expected != count or len(names) != count:
        raise SystemExit("test-outcomes: incomplete or ambiguous test listing for the split target")
    print(f"test-outcomes: split {MAIN} expects {count} {digest}")


def parse(path):
    outcomes = {}
    target = None
    expected = None
    seen = 0
    runs = Counter()
    split = None

    def finish_pass():
        if target is None:
            return
        if expected is None:
            raise SystemExit(f"test-outcomes: {path}: {target} has no `running N tests` line")
        if seen != expected:
            raise SystemExit(
                f"test-outcomes: {path}: {target} ran {expected} tests but {seen} outcomes were found")

    with open(path, encoding="utf-8", errors="replace") as log:
        for raw in log:
            line = ANSI.sub("", raw.rstrip("\n"))
            m = SPLIT.fullmatch(line)
            if m:
                if split is not None or runs[MAIN]:
                    raise SystemExit(f"test-outcomes: {path}: unexpected split test listing")
                split = (int(m.group(1)), m.group(2))
                continue
            m = RUNNING.match(line) or DOCTESTS.match(line)
            if m:
                finish_pass()
                target = m.group(1)
                allowed = 2 if target == MAIN and split is not None else 1
                runs[target] += 1
                if runs[target] > allowed:
                    raise SystemExit(f"test-outcomes: {path}: target ran twice: {target}")
                expected = None
                seen = 0
                continue
            m = COUNT.match(line)
            if m and target is not None and expected is None:
                expected = int(m.group(1))
                continue
            m = OUTCOME.match(line)
            if m:
                if target is None:
                    raise SystemExit(f"test-outcomes: {path}: a test outcome before any target: {line}")
                name = f"{target}::{m.group(1)}"
                if name in outcomes:
                    raise SystemExit(f"test-outcomes: {path}: two outcomes for {name}")
                outcomes[name] = m.group(2)
                seen += 1
    finish_pass()
    if split is not None:
        if runs[MAIN] != 2:
            raise SystemExit(f"test-outcomes: {path}: expected two passes for {MAIN}")
        prefix = f"{MAIN}::"
        # Libtest adds this annotation to outcomes, but omits it from --list.
        names = (
            name.removeprefix(prefix).removesuffix(" - should panic")
            for name in outcomes
            if name.startswith(prefix)
        )
        if fingerprint(names) != split:
            raise SystemExit(f"test-outcomes: {path}: {MAIN} split outcomes do not match the test listing")
    if not outcomes:
        raise SystemExit(f"test-outcomes: {path}: no test outcomes found")
    return outcomes


def read_list(path):
    rows = {}
    with open(path, encoding="utf-8") as f:
        for n, line in enumerate(f, 1):
            name, sep, outcome = line.rstrip("\n").rpartition("\t")
            if not sep or not name:
                raise SystemExit(f"test-outcomes: {path}:{n}: not `name<TAB>outcome`")
            rows[name] = outcome
    return rows


def main(argv):
    if argv == ["expect-main"]:
        expect_main(sys.stdin)
        return 0
    if len(argv) in (2, 3) and argv[0] == "list":
        outcomes = parse(argv[1])
        text = "".join(f"{name}\t{outcomes[name]}\n" for name in sorted(outcomes))
        if len(argv) == 3:
            with open(argv[2], "w", encoding="utf-8") as out:
                out.write(text)
        else:
            sys.stdout.write(text)
        return 0
    if len(argv) == 3 and argv[0] == "compare":
        base, new = read_list(argv[1]), read_list(argv[2])
        added = sorted(set(new) - set(base))
        removed = sorted(set(base) - set(new))
        changed = sorted(n for n in set(base) & set(new) if base[n] != new[n])
        for name in added:
            print(f"added\t{name}\t{new[name]}")
        for name in removed:
            print(f"removed\t{name}\t{base[name]}")
        for name in changed:
            print(f"changed\t{name}\t{base[name]} -> {new[name]}")
        print(f"test-outcomes: {len(base)} before, {len(new)} after: "
              f"{len(added)} added, {len(removed)} removed, {len(changed)} changed")
        return 1 if added or removed or changed else 0
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
