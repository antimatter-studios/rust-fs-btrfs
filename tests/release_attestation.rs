//! The release workflow attests the crate it publishes.
//!
//! A version on crates.io says nothing about where it was built: anyone
//! holding a publish token could have uploaded it from their own machine.
//! `release.yml` therefore packages the crate, publishes it, checks that
//! the file it packaged is byte-for-byte the one crates.io serves, and
//! signs a build-provenance attestation over that file with the
//! workflow's own identity. The same `.crate` is attached to the GitHub
//! release for the tag, so anyone can check a download with
//!
//! ```text
//! gh attestation verify <crate> --repo <owner>/<repo> \
//!     --signer-workflow <owner>/<repo>/.github/workflows/release.yml
//! ```
//!
//! Nothing else notices if that step goes. The workflow runs only on a
//! version tag, and a release without an attestation publishes exactly
//! as green as one with it; the gap would surface the first time someone
//! tried to verify a download, long after the version was taken. This
//! file makes the loss loud on the pull request that causes it.
//!
//! It also keeps the privileges where they are needed. The attesting job
//! must be able to mint an OIDC token, write an attestation and attach a
//! release asset; no other job, and not the workflow as a whole, may
//! hold any of those grants.
//!
//! The tests a tag runs are ci.yml's, called back through
//! `workflow_call`; no copy of them is kept here ([`release_gate_gaps`]).
//!
//! The command-line tools' tarballs are packaged, attested and attached
//! by rust-fs-core's reusable release-cli workflow, which this one calls
//! at a pinned commit; no copy of it is kept here ([`release_cli_gaps`]).
//!
//! The workflow is PARSED rather than scanned, so a step name, a comment
//! or a quoted string cannot satisfy a check meant for a real step.

use saphyr::{LoadableYamlNode, Yaml};
use std::path::Path;

const WORKFLOW: &str = ".github/workflows/release.yml";

/// The action that signs the attestation, up to its `@`.
const ATTEST: &str = "actions/attest-build-provenance@";

/// The grants the attesting job needs, each at `write`: an OIDC token
/// to sign with, the attestation store, and the release to attach to.
const GRANTS: &[&str] = &["id-token", "attestations", "contents"];

fn load(yaml: &str) -> Yaml<'static> {
    let mut docs = Yaml::load_from_str(yaml).expect("the workflow parses as YAML");
    assert_eq!(docs.len(), 1, "one YAML document");
    docs.remove(0)
}

fn workflow() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(WORKFLOW);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {WORKFLOW}: {e}"))
}

/// The lines of a `run:` script that are commands, not comments.
fn commands(step: &Yaml) -> Vec<String> {
    let Some(run) = step.as_mapping_get("run").and_then(Yaml::as_str) else {
        return Vec::new();
    };
    run.replace("\\\n", " ")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// The commands in a step that start with `program`, so an `echo` or
/// a string mentioning it does not count.
fn invocations(step: &Yaml, program: &str) -> Vec<String> {
    commands(step)
        .into_iter()
        .filter(|c| c.starts_with(program))
        .collect()
}

fn runs(step: &Yaml, program: &str) -> bool {
    !invocations(step, program).is_empty()
}

/// Every grant in `permissions` that is `write`, by name. `write-all`
/// grants every one.
fn write_grants(permissions: Option<&Yaml>) -> Vec<String> {
    let Some(permissions) = permissions else {
        return Vec::new();
    };
    if permissions.as_str() == Some("write-all") {
        return GRANTS.iter().map(|g| (*g).to_owned()).collect();
    }
    let Some(map) = permissions.as_mapping() else {
        return Vec::new();
    };
    map.iter()
        .filter(|(_, v)| v.as_str() == Some("write"))
        .filter_map(|(k, _)| k.as_str().map(str::to_owned))
        .filter(|k| GRANTS.contains(&k.as_str()))
        .collect()
}

fn is_full_sha(pin: &str) -> bool {
    pin.len() == 40
        && pin
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Everything wrong with how `yaml` attests what it publishes; empty
/// when nothing is.
fn attestation_gaps(yaml: &str) -> Vec<String> {
    let doc = load(yaml);
    let mut gaps = Vec::new();
    for grant in write_grants(doc.as_mapping_get("permissions")) {
        gaps.push(format!(
            "the workflow-level permissions grant {grant}: write to every job"
        ));
    }
    let jobs = doc
        .as_mapping_get("jobs")
        .and_then(Yaml::as_mapping)
        .expect("the workflow has jobs");
    let mut attesting = 0;
    for (name, job) in jobs {
        // The tools' tarballs are attested by rust-fs-core's release-cli
        // workflow, which this job calls; `release_cli_gaps` holds it.
        if calls_core_release_cli(job) {
            continue;
        }
        let name = name.as_str().unwrap_or("?");
        let steps: Vec<&Yaml> = job
            .as_mapping_get("steps")
            .and_then(Yaml::as_sequence)
            .map(|s| s.iter().collect())
            .unwrap_or_default();
        let granted = write_grants(job.as_mapping_get("permissions"));
        let attest_at = steps.iter().position(|s| {
            s.as_mapping_get("uses")
                .and_then(Yaml::as_str)
                .is_some_and(|u| u.starts_with(ATTEST))
        });
        let Some(at) = attest_at else {
            for grant in granted {
                gaps.push(format!(
                    "job {name} attests nothing but holds {grant}: write"
                ));
            }
            continue;
        };
        attesting += 1;
        let step = steps[at];
        let uses = step
            .as_mapping_get("uses")
            .and_then(Yaml::as_str)
            .unwrap_or("");
        let pin = &uses[ATTEST.len()..];
        if !is_full_sha(pin) {
            gaps.push(format!(
                "job {name} uses {uses}, which a moved tag can redirect; pin a full commit SHA"
            ));
        }
        let subject = step
            .as_mapping_get("with")
            .and_then(|w| w.as_mapping_get("subject-path"))
            .and_then(Yaml::as_str)
            .unwrap_or("");
        if !subject.contains(".crate") {
            gaps.push(format!(
                "job {name} attests {subject:?}, not the packaged .crate"
            ));
        }
        if !steps[..at].iter().any(|s| runs(s, "cargo package")) {
            gaps.push(format!("job {name} attests before any `cargo package`"));
        }
        if !steps[..at].iter().any(|s| runs(s, "cargo publish")) {
            gaps.push(format!(
                "job {name} attests before `cargo publish`, so what it signs is not \
                 known to be what was published"
            ));
        }
        if !steps[at + 1..].iter().any(|s| {
            invocations(s, "gh release upload")
                .iter()
                .any(|c| c.contains(".crate"))
        }) {
            gaps.push(format!(
                "job {name} does not attach the attested .crate to the GitHub release"
            ));
        }
        for grant in GRANTS {
            if !granted.iter().any(|g| g == grant) {
                gaps.push(format!("job {name} attests without {grant}: write"));
            }
        }
    }
    if attesting == 0 {
        gaps.push(format!("no job in the workflow uses {ATTEST}<sha>"));
    }
    gaps
}

/// The steps of a job.
fn steps_of<'a>(job: &'a Yaml<'a>) -> Vec<&'a Yaml<'a>> {
    job.as_mapping_get("steps")
        .and_then(Yaml::as_sequence)
        .map(|s| s.iter().collect())
        .unwrap_or_default()
}

/// Where a job's attestation step is, and what it attests.
fn attest_step<'a>(job: &'a Yaml<'a>) -> Option<(usize, &'a str, String)> {
    let steps = steps_of(job);
    let at = steps.iter().position(|s| {
        s.as_mapping_get("uses")
            .and_then(Yaml::as_str)
            .is_some_and(|u| u.starts_with(ATTEST))
    })?;
    let uses = steps[at]
        .as_mapping_get("uses")
        .and_then(Yaml::as_str)
        .unwrap_or("");
    let subject = steps[at]
        .as_mapping_get("with")
        .and_then(|w| w.as_mapping_get("subject-path"))
        .and_then(Yaml::as_str)
        .unwrap_or("")
        .to_string();
    Some((at, uses, subject))
}

/// Whether a job attests the command-line tools' release tarballs itself.
fn attests_tarballs(job: &Yaml) -> bool {
    attest_step(job).is_some_and(|(_, _, subject)| subject.contains(".tar.gz"))
}

/// The branch gate, called from release.yml so a tag runs the one
/// definition of the tests rather than a copy of them.
const BRANCH_GATE: &str = "./.github/workflows/ci.yml";

/// Whether a job is a call to the branch gate, ci.yml.
fn calls_branch_gate(job: &Yaml) -> bool {
    job.as_mapping_get("uses")
        .and_then(Yaml::as_str)
        .is_some_and(|u| u.trim() == BRANCH_GATE)
}

/// The reusable workflow that packages, attests and attaches the tools'
/// tarballs for every repository in the family, up to its `@`.
const CORE_RELEASE_CLI: &str = "antimatter-studios/rust-fs-core/.github/workflows/release-cli.yml@";

/// Whether a job is a call to rust-fs-core's release-cli workflow.
fn calls_core_release_cli(job: &Yaml) -> bool {
    job.as_mapping_get("uses")
        .and_then(Yaml::as_str)
        .is_some_and(|u| u.starts_with(CORE_RELEASE_CLI))
}

/// The names in a job's `needs`, whether written as one or as a list.
fn needs_of(job: &Yaml) -> Vec<String> {
    let Some(needs) = job.as_mapping_get("needs") else {
        return Vec::new();
    };
    if let Some(one) = needs.as_str() {
        return vec![one.to_owned()];
    }
    needs
        .as_sequence()
        .map(|s| {
            s.iter()
                .filter_map(Yaml::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Everything wrong with how `yaml` ships the command-line tools'
/// tarballs; empty when nothing is.
///
/// The tarballs are rust-fs-core's to package: one reusable workflow,
/// `release-cli.yml`, builds them natively per platform, checks them and,
/// from the one job that holds write grants, attests and attaches them.
/// This repository once carried its own copy of all of that -- a
/// `package-cli` matrix, an attest-and-attach job and
/// `scripts/package-cli.sh` -- and the family's copies drifted (#251).
///
/// So the workflow must call core's at a full commit SHA (a tag can be
/// moved), after the gate and after `publish` (one job creates the
/// release), granting the three writes the attach job needs, with
/// `core-ref` the ref its own `env` names -- `with:` cannot read `env`, so
/// the call repeats it -- and `toolchain` the one `toolchain` names -- and
/// no job here may attest tarballs of its own.
fn release_cli_gaps(yaml: &str, toolchain: &str) -> Vec<String> {
    let doc = load(yaml);
    // The ref this workflow checks the sibling out at for its own jobs. The
    // call below cannot read it, so it repeats it, and the two are one value:
    // tests/ci_profile.rs holds every ref in this repository to `latest`, and
    // this holds the repeat to the one it repeats.
    let env_ref = doc
        .as_mapping_get("env")
        .and_then(|e| e.as_mapping_get("FS_CORE_REF"))
        .and_then(Yaml::as_str)
        .unwrap_or("")
        .to_owned();
    let jobs = doc
        .as_mapping_get("jobs")
        .and_then(Yaml::as_mapping)
        .expect("the workflow has jobs");
    let mut gaps = Vec::new();
    let mut calls = 0;
    for (name, job) in jobs {
        let name = name.as_str().unwrap_or("?");
        if attests_tarballs(job) {
            gaps.push(format!(
                "job {name} attests tarballs itself, a copy of what rust-fs-core's \
                 release-cli workflow does"
            ));
        }
        if !calls_core_release_cli(job) {
            continue;
        }
        calls += 1;
        let uses = job
            .as_mapping_get("uses")
            .and_then(Yaml::as_str)
            .unwrap_or("");
        if !is_full_sha(&uses[CORE_RELEASE_CLI.len()..]) {
            gaps.push(format!(
                "job {name} calls {uses}, which a moved tag can redirect; pin a full commit SHA"
            ));
        }
        let needs = needs_of(job);
        // The tests are wherever they run: a job that runs `chore test`
        // itself, or the call to the branch gate that is their one
        // definition.
        let tests: Vec<String> = jobs
            .iter()
            .filter(|(_, other)| {
                calls_branch_gate(other) || steps_of(other).iter().any(|s| runs(s, "chore test"))
            })
            .map(|(other, _)| other.as_str().unwrap_or("?").to_owned())
            .collect();
        if !needs.iter().any(|n| tests.contains(n)) {
            gaps.push(format!("job {name} does not wait for the tests"));
        }
        if !needs.iter().any(|n| n == "publish") {
            gaps.push(format!("job {name} does not wait for `publish`"));
        }
        let granted = write_grants(job.as_mapping_get("permissions"));
        for grant in GRANTS {
            if !granted.iter().any(|g| g == grant) {
                gaps.push(format!(
                    "job {name} calls release-cli without {grant}: write"
                ));
            }
        }
        let input = |key: &str| {
            job.as_mapping_get("with")
                .and_then(|w| w.as_mapping_get(key))
                .and_then(Yaml::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let core_ref = input("core-ref");
        if core_ref != env_ref {
            gaps.push(format!(
                "job {name} passes core-ref {core_ref:?}, not {env_ref:?}, the FS_CORE_REF this \
                 workflow's own env names"
            ));
        }
        let called_with = input("toolchain");
        if called_with != toolchain {
            gaps.push(format!(
                "job {name} passes toolchain {called_with:?}, not {toolchain}, the one \
                 rust-toolchain.toml pins"
            ));
        }
    }
    if calls != 1 {
        gaps.push(format!(
            "{calls} jobs call {CORE_RELEASE_CLI}<sha>; the tarballs need exactly one"
        ));
    }
    gaps
}

/// Whether the workflow `yaml` can be called, which is what makes
/// `uses: ./.github/workflows/ci.yml` a workflow call rather than an error.
fn declares_workflow_call(yaml: &str) -> bool {
    let doc = load(yaml);
    let Some(on) = doc.as_mapping_get("on") else {
        return false;
    };
    if let Some(mapping) = on.as_mapping() {
        return mapping
            .iter()
            .any(|(key, _)| key.as_str() == Some("workflow_call"));
    }
    on.as_sequence()
        .is_some_and(|events| events.iter().any(|e| e.as_str() == Some("workflow_call")))
}

/// Everything wrong with a release workflow that keeps its own copy of the
/// branch gate's tests, or calls it at all; empty when nothing is.
///
/// A tag's tree has already passed on main, and a copy of the test steps
/// here had drifted from that gate before -- it lost the fixtures and the
/// guest the oracle tools live in -- while still reporting green. So the
/// tests are ci.yml's, called once, and this workflow runs no tier, lint or
/// fixture task of its own.
fn release_gate_gaps(yaml: &str, ci: &str) -> Vec<String> {
    let doc = load(yaml);
    let jobs = doc
        .as_mapping_get("jobs")
        .and_then(Yaml::as_mapping)
        .expect("the workflow has jobs");
    let mut gaps = Vec::new();
    let calls = jobs
        .iter()
        .filter(|(_, job)| calls_branch_gate(job))
        .count();
    if calls != 1 {
        gaps.push(format!(
            "{calls} jobs call {BRANCH_GATE}; the tests need exactly one"
        ));
    }
    if !declares_workflow_call(ci) {
        gaps.push(format!(
            "{BRANCH_GATE} is called but ci.yml does not declare `workflow_call`, so the \
             call fails rather than running the gate"
        ));
    }
    for (name, job) in jobs {
        let name = name.as_str().unwrap_or("?");
        for step in steps_of(job) {
            for task in ["chore test", "chore lint", "chore fixtures", "chore tools"] {
                if runs(step, task) {
                    gaps.push(format!(
                        "job {name} runs `{task}` itself, a copy of what {BRANCH_GATE} runs"
                    ));
                }
            }
        }
    }
    gaps
}

/// The `channel` rust-toolchain.toml pins.
fn pinned_toolchain() -> String {
    let file =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml"))
            .expect("read rust-toolchain.toml");
    file.lines()
        .find_map(|l| l.trim().strip_prefix("channel = \""))
        .and_then(|r| r.split_once('"'))
        .map(|(v, _)| v.to_owned())
        .expect("rust-toolchain.toml pins a channel")
}

#[test]
fn the_release_workflow_ships_the_tarballs_through_cores_release_cli() {
    let gaps = release_cli_gaps(&workflow(), &pinned_toolchain());
    assert!(
        gaps.is_empty(),
        "{WORKFLOW} must ship the command-line tarballs by calling rust-fs-core's \
         release-cli workflow, pinned by SHA, and keep no copy of it: {gaps:#?}"
    );
}

/// The tag runs the branch gate, not a copy of it.
#[test]
fn the_release_gate_is_the_branch_gate() {
    let ci = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/ci.yml"),
    )
    .expect("read ci.yml");
    let gaps = release_gate_gaps(&workflow(), &ci);
    assert!(
        gaps.is_empty(),
        "{WORKFLOW} must run the tests by calling ci.yml, and keep no copy of them: {gaps:#?}"
    );
}

/// The release-gate reader answers for the shapes it is meant to catch.
#[test]
fn the_release_gate_reader_discriminates() {
    let ci = "on:\n  workflow_call:\n";
    let good = "jobs:\n  gate:\n    uses: ./.github/workflows/ci.yml\n";
    let gaps = |yaml: &str| release_gate_gaps(yaml, ci);
    assert_eq!(gaps(good), Vec::<String>::new(), "{good}");
    let expect = |yaml: &str, ci: &str, want: &str| {
        let found = release_gate_gaps(yaml, ci);
        assert!(
            found.iter().any(|g| g.contains(want)),
            "expected a gap mentioning {want:?}, got {found:#?} for\n{yaml}"
        );
    };
    expect(
        "jobs:\n  test:\n    steps:\n      - run: chore test\n",
        ci,
        "runs `chore test` itself",
    );
    expect(
        "jobs:\n  test:\n    steps:\n      - run: chore lint\n",
        ci,
        "the tests need exactly one",
    );
    expect(
        "jobs:\n  gate:\n    uses: ./.github/workflows/ci.yml\n  again:\n    uses: ./.github/workflows/ci.yml\n",
        ci,
        "the tests need exactly one",
    );
    expect(
        good,
        "on:\n  push: {}\n",
        "does not declare `workflow_call`",
    );
}

/// The copies the reusable workflow replaced are gone, and nothing a run
/// reads calls them.
#[test]
fn no_local_copy_of_the_tarball_packaging_remains() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for copy in [
        "scripts/package-cli.sh",
        "tests/scripts/test-package-cli.sh",
    ] {
        assert!(
            !root.join(copy).exists(),
            "{copy} is a copy of rust-fs-core's packaging; run `../rust-fs-core/scripts/package-cli.sh`"
        );
    }
    let workflows = root.join(".github/workflows");
    for entry in std::fs::read_dir(&workflows).expect("read .github/workflows") {
        let path = entry.expect("a workflow").path();
        let text = std::fs::read_to_string(&path).expect("read a workflow");
        let calls: Vec<&str> = text
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .filter(|l| {
                l.contains("scripts/package-cli.sh")
                    && !l.contains("rust-fs-core/scripts/package-cli.sh")
            })
            .collect();
        assert!(
            calls.is_empty(),
            "{} runs a local scripts/package-cli.sh: {calls:#?}",
            path.display()
        );
    }
}

/// The release-cli reader answers for the shapes it is meant to catch.
#[test]
fn the_release_cli_reader_discriminates() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let good = format!(
        "permissions:\n  contents: read\n\
         env:\n  FS_CORE_REF: v0.2.23\n\
         jobs:\n  test:\n    steps:\n      - run: chore test\n\
         \x20 publish:\n    needs: test\n    steps:\n      - run: cargo publish\n\
         \x20 cli:\n    needs: [test, publish]\n\
         \x20   permissions:\n      contents: write\n      id-token: write\n      attestations: write\n\
         \x20   uses: {CORE_RELEASE_CLI}{sha} # v0.2.23\n\
         \x20   with:\n      core-ref: v0.2.23\n      toolchain: 1.95.0\n"
    );
    let gaps = |yaml: &str| release_cli_gaps(yaml, "1.95.0");
    assert_eq!(gaps(&good), Vec::<String>::new(), "{good}");
    let expect = |yaml: String, want: &str| {
        let found = gaps(&yaml);
        assert!(
            found.iter().any(|g| g.contains(want)),
            "expected a gap mentioning {want:?}, got {found:#?} for\n{yaml}"
        );
    };
    expect(
        good.replace("rust-fs-core/.github", "rust-fs-other/.github"),
        "0 jobs call",
    );
    expect(good.replace(sha, "v0.2.23"), "pin a full commit SHA");
    expect(
        good.replace("[test, publish]", "test"),
        "does not wait for `publish`",
    );
    expect(
        good.replace("[test, publish]", "publish"),
        "does not wait for the tests",
    );
    for grant in GRANTS {
        expect(
            good.replace(&format!("      {grant}: write\n"), ""),
            &format!("without {grant}: write"),
        );
    }
    expect(
        good.replace("core-ref: v0.2.23", "core-ref: v0.2.18"),
        "passes core-ref",
    );
    expect(
        good.replace("  FS_CORE_REF: v0.2.23\n", ""),
        "passes core-ref",
    );
    expect(
        good.replace("toolchain: 1.95.0", "toolchain: stable"),
        "passes toolchain",
    );
    // A local attest-and-attach job beside the call is a copy.
    expect(
        good.replace(
            "  publish:\n",
            &format!(
                "  release-cli:\n    steps:\n      - uses: {ATTEST}{sha}\n        with:\n          subject-path: dist/*.tar.gz\n  publish:\n"
            ),
        ),
        "job release-cli attests tarballs itself",
    );
}

#[test]
fn the_release_workflow_attests_the_crate_it_publishes() {
    let gaps = attestation_gaps(&workflow());
    assert!(
        gaps.is_empty(),
        "{WORKFLOW} must attest the .crate it publishes, from the one job that \
         publishes it, with only that job privileged: {gaps:#?}"
    );
}

/// The reader answers for the inputs it is meant to catch, and not for
/// the ones it is not.
#[test]
fn the_reader_discriminates() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let good = format!(
        "permissions:\n  contents: read\n\
         jobs:\n  test:\n    steps:\n      - run: cargo test\n\
         \x20 publish:\n    permissions:\n      id-token: write\n      attestations: write\n      contents: write\n\
         \x20   steps:\n      - run: cargo package --no-verify\n      - run: cargo publish\n\
         \x20     - uses: {ATTEST}{sha} # v4.2.2\n        with:\n          subject-path: target/package/*.crate\n\
         \x20     - run: gh release upload \"$GITHUB_REF_NAME\" target/package/*.crate --clobber\n"
    );
    assert_eq!(attestation_gaps(&good), Vec::<String>::new(), "{good}");

    let expect = |yaml: String, want: &str| {
        let gaps = attestation_gaps(&yaml);
        assert!(
            gaps.iter().any(|g| g.contains(want)),
            "expected a gap mentioning {want:?}, got {gaps:#?} for\n{yaml}"
        );
    };
    // The step gone entirely, or only named in a comment.
    let no_step = good.replace(&format!("      - uses: {ATTEST}{sha} # v4.2.2\n        with:\n          subject-path: target/package/*.crate\n"), "      # uses: actions/attest-build-provenance\n");
    expect(no_step, "no job in the workflow uses");
    // Pinned to a tag.
    expect(good.replace(sha, "v4.2.2"), "pin a full commit SHA");
    // Each grant dropped in turn.
    for grant in GRANTS {
        expect(
            good.replace(&format!("      {grant}: write\n"), ""),
            &format!("attests without {grant}: write"),
        );
    }
    // A grant hoisted to the whole workflow.
    expect(
        good.replace(
            "permissions:\n  contents: read\n",
            "permissions:\n  id-token: write\n",
        ),
        "workflow-level permissions grant id-token",
    );
    expect(
        good.replace(
            "permissions:\n  contents: read\n",
            "permissions: write-all\n",
        ),
        "workflow-level permissions grant attestations",
    );
    // A job that attests nothing, holding a grant.
    expect(
        good.replace(
            "  test:\n    steps:",
            "  test:\n    permissions:\n      id-token: write\n    steps:",
        ),
        "job test attests nothing but holds id-token: write",
    );
    // Signing before publishing, or something other than the crate.
    expect(
        good.replace("      - run: cargo publish\n", "")
            .replace("--clobber\n", "--clobber\n      - run: cargo publish\n"),
        "attests before `cargo publish`",
    );
    expect(
        good.replace(
            "subject-path: target/package/*.crate",
            "subject-path: Cargo.toml",
        ),
        "not the packaged .crate",
    );
    expect(
        good.replace(
            "      - run: cargo package --no-verify\n",
            "      - run: echo '# cargo package'\n",
        ),
        "attests before any `cargo package`",
    );
    // Not attached to the release.
    expect(
        good.replace("gh release upload", "echo gh-release-upload"),
        "does not attach the attested .crate",
    );
}

/// The action that keeps a job's files after the runner goes, up to its `@`.
const UPLOAD: &str = "actions/upload-artifact@";

/// The shared wrapper that waits for the artifact service before uploading,
/// up to its `@` (#680). Every upload in ci.yml goes through it so a brief
/// refusal does not fail a job whose tests passed.
const CORE_UPLOAD: &str = "antimatter-studios/rust-fs-core/.github/actions/upload-artifact@";

/// The major version of `actions/upload-artifact` that ci.yml's uploads use,
/// so the release keeps its logs with the same major the branch gate does.
/// ci.yml uploads through [CORE_UPLOAD], whose upload step pins
/// `actions/upload-artifact` v4.6.2; a direct upload used to say its major
/// itself, and a regression to one is refused here.
fn ci_upload_major() -> String {
    let ci = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/ci.yml");
    let text = std::fs::read_to_string(&ci).expect("read ci.yml");
    let uses: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let line = l.trim();
            line.strip_prefix("- uses: ")
                .or_else(|| line.strip_prefix("uses: "))
        })
        .filter(|u| u.contains("upload-artifact"))
        .collect();
    assert!(
        !uses.is_empty(),
        "ci.yml uses {CORE_UPLOAD} to keep a job's files"
    );
    assert!(
        uses.iter().all(|u| u.starts_with(CORE_UPLOAD)),
        "ci.yml uploads through {uses:?}; every upload must wait for the artifact service through {CORE_UPLOAD}"
    );
    "4".to_owned()
}

/// Everything wrong with how `yaml` keeps the tier logs of the jobs that
/// run a tier; empty when nothing is.
///
/// Each tier writes its whole run to `tmp/logs/<tier>.log` and prints one
/// verdict line naming it, with no tail on failure. On a runner that file
/// goes with the runner unless it is uploaded, so a failed tag release
/// once left only a line count and an exit status to diagnose from
/// (#255). ci.yml has always uploaded it; release.yml did not.
///
/// So every job that runs `chore test` must, after it, upload `tmp/logs/`
/// with `if: always()` -- exactly that, since an upload that runs only on
/// success uploads nothing on the run it was wanted for -- through
/// `actions/upload-artifact` pinned to a full commit SHA (a release
/// workflow takes no moved tag) whose `# v<major>` comment matches the
/// major ci.yml uses.
fn tier_log_gaps(yaml: &str, major: &str) -> Vec<String> {
    let doc = load(yaml);
    let jobs = doc
        .as_mapping_get("jobs")
        .and_then(Yaml::as_mapping)
        .expect("the workflow has jobs");
    let mut gaps = Vec::new();
    let mut tier_jobs = 0;
    let mut gate_calls = 0;
    for (name, job) in jobs {
        let name = name.as_str().unwrap_or("?");
        // Called back, ci.yml runs the tier and uploads its logs; there is
        // nothing here to keep.
        if calls_branch_gate(job) {
            gate_calls += 1;
            continue;
        }
        let steps = steps_of(job);
        let Some(tier_at) = steps.iter().position(|s| runs(s, "chore test")) else {
            continue;
        };
        tier_jobs += 1;
        let uploads: Vec<&Yaml> = steps[tier_at + 1..]
            .iter()
            .copied()
            .filter(|s| {
                s.as_mapping_get("uses")
                    .and_then(Yaml::as_str)
                    .is_some_and(|u| u.starts_with(UPLOAD))
            })
            .filter(|s| {
                s.as_mapping_get("with")
                    .and_then(|w| w.as_mapping_get("path"))
                    .and_then(Yaml::as_str)
                    .is_some_and(|p| {
                        p.split_whitespace()
                            .any(|p| p.trim_end_matches('/') == "tmp/logs")
                    })
            })
            .collect();
        let Some(upload) = uploads.first() else {
            gaps.push(format!(
                "job {name} runs a tier and does not upload tmp/logs/ after it"
            ));
            continue;
        };
        let cond = upload
            .as_mapping_get("if")
            .and_then(Yaml::as_str)
            .unwrap_or("")
            .replace("${{", "")
            .replace("}}", "");
        if cond.trim() != "always()" {
            gaps.push(format!(
                "job {name} uploads tmp/logs/ with if: {cond:?}, not always(), so a failed \
                 run keeps nothing"
            ));
        }
        let uses = upload
            .as_mapping_get("uses")
            .and_then(Yaml::as_str)
            .unwrap_or("");
        let pin = &uses[UPLOAD.len()..];
        if !is_full_sha(pin) {
            gaps.push(format!(
                "job {name} uses {uses}, which a moved tag can redirect; pin a full commit SHA"
            ));
            continue;
        }
        // The YAML loses comments, so the version is read from the line.
        let line = yaml
            .lines()
            .find(|l| l.contains(&format!("{UPLOAD}{pin}")))
            .unwrap_or("");
        let commented = line
            .split_once("# v")
            .map(|(_, v)| v.split(['.', ' ']).next().unwrap_or("").to_owned())
            .unwrap_or_default();
        if commented != major {
            gaps.push(format!(
                "job {name} pins {uses} as v{commented:?}, not v{major}, the major ci.yml uses"
            ));
        }
    }
    if tier_jobs == 0 && gate_calls == 0 {
        gaps.push("no job in the workflow runs `chore test` or calls the branch gate".to_owned());
    }
    gaps
}

#[test]
fn the_release_workflow_keeps_its_tier_logs() {
    let gaps = tier_log_gaps(&workflow(), &ci_upload_major());
    assert!(
        gaps.is_empty(),
        "{WORKFLOW} must upload tmp/logs/ with if: always() after `chore test`, as ci.yml \
         does, so a failed release can be read rather than inferred (#255): {gaps:#?}"
    );
}

/// The tier-log reader answers for the shapes it is meant to catch.
#[test]
fn the_tier_log_reader_discriminates() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let good = format!(
        "jobs:\n  test:\n    steps:\n      - run: chore test\n\
         \x20     - name: Keep the tier logs\n        uses: {UPLOAD}{sha} # v4.6.2\n\
         \x20       if: ${{{{ always() }}}}\n        with:\n          path: tmp/logs/\n"
    );
    let gaps = |yaml: &str| tier_log_gaps(yaml, "4");
    assert_eq!(gaps(&good), Vec::<String>::new(), "{good}");
    let expect = |yaml: String, want: &str| {
        let found = gaps(&yaml);
        assert!(
            found.iter().any(|g| g.contains(want)),
            "expected a gap mentioning {want:?}, got {found:#?} for\n{yaml}"
        );
    };
    expect(
        good.replace("chore test", "chore lint"),
        "no job in the workflow runs",
    );
    expect(
        good.replace("path: tmp/logs/", "path: target/"),
        "does not upload tmp/logs/",
    );
    // Uploaded before the tier ran, so it holds nothing.
    expect(
        good.replace("      - run: chore test\n", "")
            .replace("tmp/logs/\n", "tmp/logs/\n      - run: chore test\n"),
        "does not upload tmp/logs/",
    );
    expect(good.replace("always()", "success()"), "not always()");
    expect(
        good.replace("        if: ${{ always() }}\n", ""),
        "not always()",
    );
    expect(
        good.replace(&format!("{sha} # v4.6.2"), "v4"),
        "pin a full commit SHA",
    );
    expect(
        good.replace("# v4.6.2", "# v7.0.1"),
        "the major ci.yml uses",
    );
    expect(good.replace(" # v4.6.2", ""), "the major ci.yml uses");
}
