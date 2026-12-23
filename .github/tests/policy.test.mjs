import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { auditWiring, LIST, loadModel, planCollection } from "../budget-wiring.mjs";
import { evaluate, root, workflows } from "../workflow-graph.mjs";
import { assertWorkflow, isRecord } from "../workflow-input.mjs";

import { event, history, runClassifier } from "./fixtures.mjs";

test("real git histories authorize only same-repository release branches and semantic release diffs", () => {
  const h = history();
  try {
    assert.equal(runClassifier(h, event()).isReleaseOnly, true);
    const human = event();
    human.pull_request.user.login = "human";
    assert.equal(runClassifier(h, human).isReleaseOnly, true);
    for (const payload of [event("feature"), event("release-plz-forged", true)]) {
      assert.equal(runClassifier(h, payload).macosRequired, true);
    }
    for (const head of [h.source, h.dependency])
      assert.equal(runClassifier(h, event(), head).macosRequired, true);
    assert.equal(runClassifier(h, "{broken").macosRequired, true);
    assert.equal(runClassifier(h, event(), "missing-ref").macosRequired, true);
    const savedBase = h.base;
    const injected = resolve(h.dir, "injected-output");
    h.base = `--output=${injected}`;
    assert.equal(runClassifier(h, event()).macosRequired, true);
    assert.equal(existsSync(injected), false);
    h.base = savedBase;
    assert.match(runClassifier(h, { event_name: "surprise" }).reason ?? "", /surprise/);
    for (const event_name of [
      "push",
      "release",
      "workflow_run",
      "repository_dispatch",
      "schedule",
      "workflow_dispatch",
    ])
      assert.equal(runClassifier(h, { event_name }).macosRequired, false);
    // A registry package with the same name as a local crate must retain its version.
    h.git("checkout", "-q", h.base);
    writeFileSync(
      resolve(h.dir, "Cargo.lock"),
      'version = 4\n[[package]]\nname = "onebudgetspec-core"\nversion = "0.1.4"\n[[package]]\nname = "onebudgetspec-core"\nversion = "0.1.5"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n',
    );
    assert.equal(runClassifier(h, event(), h.commit()).macosRequired, true);
    h.git("checkout", "-q", h.base);
    writeFileSync(
      resolve(h.dir, "Cargo.lock"),
      'version = 4\n[[package]]\nname = "onebudgetspec-core"\nversion = "0.1.5"\n[[package]]\nname = "onebudgetspec-core"\nversion = "0.1.4"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n',
    );
    assert.equal(runClassifier(h, event(), h.commit()).isReleaseOnly, true);
  } finally {
    rmSync(h.dir, { recursive: true, force: true });
  }
});

test("carriers exercise the real command with success, cancellation, missing work and authorized skips", () => {
  /** @param {import("../contracts.js").Needs} needs @param {string[]} args */
  const invoke = (needs, args = []) =>
    spawnSync("node", [resolve(root, ".github/job-results.mjs"), ...args], {
      env: { ...process.env, NEEDS: JSON.stringify(needs) },
      encoding: "utf8",
    });
  const policy = { result: "success", outputs: { macosRequired: "false" } };
  const completed = invoke({ policy, "mac-proof": { result: "success" } });
  assert.equal(completed.status, 0);
  assert.doesNotMatch(completed.stdout, /no Mac tests ran/);
  const omitted = invoke({ policy, "mac-proof": { result: "skipped" } });
  assert.equal(omitted.status, 0);
  assert.match(omitted.stdout, /no Mac tests ran/);
  for (const result of ["failure", "cancelled", undefined])
    assert.notEqual(invoke({ policy, "mac-proof": { result } }).status, 0);
  assert.notEqual(
    invoke({
      policy: { ...policy, outputs: { macosRequired: "true" } },
      "mac-proof": { result: "skipped" },
    }).status,
    0,
  );
  for (const result of ["failure", "cancelled", "skipped", undefined])
    assert.notEqual(
      invoke({ policy: { ...policy, result }, "mac-proof": { result: "skipped" } }).status,
      0,
    );
  for (const result of ["success", "failure", "cancelled", "skipped", undefined]) {
    const outcome = invoke({ gate: { result }, deny: { result: "success" } });
    assert.equal(outcome.status === 0, result === "success");
  }
  // Job names restated as arguments could drift from the needs list, so they are refused.
  const restated = invoke({ policy, "mac-proof": { result: "success" } }, ["policy"]);
  assert.notEqual(restated.status, 0);
  assert.match(restated.stderr, /every job in NEEDS is required/);
});

test("each semantic version surface admits only version content over real git diffs", () => {
  const cases = [
    [
      "Cargo.toml",
      '[workspace.package]\nversion="0.1.4"\n[workspace.dependencies]\nlocal={path="crates/local",version="=0.1.4"}\nexternal="1.0.0"\n',
      'external="1.0.0"',
      'external="2.0.0"',
    ],
    [
      "crates/example/Cargo.toml",
      '[package]\nname="example"\nversion="0.1.4"\nedition="2021"\n[dev-dependencies]\nlocal={path="../local",version="0.1.4"}\n',
      'edition="2021"',
      'edition="2024"',
    ],
    [
      "sdks/python/pyproject.toml",
      '[project]\nname="onebudgetspec-sdk"\nversion="0.1.4"\ndependencies=["onebudgetspec-cli==0.1.4","registry==1.0.0"]\n[tool.uv.sources]\nonebudgetspec-cli={workspace=true}\n',
      "registry==1.0.0",
      "registry==2.0.0",
    ],
    [
      "uv.lock",
      'version=1\n[[package]]\nname="onebudgetspec-sdk"\nversion="0.1.4"\nsource={editable="sdks/python"}\n[[package]]\nname="onebudgetspec-sdk"\nversion="1.0.0"\nsource={registry="https://pypi.org/simple"}\n',
      'version="1.0.0"',
      'version="2.0.0"',
    ],
    [
      "bun.lock",
      '{"workspaces":{"npm/cli":{"name":"@onebudgetspec/cli","version":"0.1.4"}},"packages":{"@onebudgetspec/cli":["@onebudgetspec/cli@1.0.0","registry",{},"hash"]}}',
      "@onebudgetspec/cli@1.0.0",
      "@onebudgetspec/cli@2.0.0",
    ],
    [
      "sdks/python/src/onebudgetspec_sdk/__init__.py",
      '__version__ = "0.1.4"\nPUBLIC = "old"\n',
      'PUBLIC = "old"',
      'PUBLIC = "new"',
    ],
    [
      "sdks/typescript/src/index.ts",
      'export const VERSION = "0.1.4";\nexport const PUBLIC = "old";\n',
      'PUBLIC = "old"',
      'PUBLIC = "new"',
    ],
  ];
  for (const [path, before, content, changed] of cases) {
    const h = history();
    try {
      h.git("checkout", "-q", h.base);
      mkdirSync(dirname(resolve(h.dir, path)), { recursive: true });
      writeFileSync(resolve(h.dir, path), before);
      h.base = h.commit();
      assert.equal(
        runClassifier(h, event(), h.base).macosRequired,
        true,
        "empty diff requires coverage",
      );
      writeFileSync(resolve(h.dir, path), before.replaceAll("0.1.4", "0.1.5"));
      assert.equal(runClassifier(h, event(), h.commit()).isReleaseOnly, true, path);
      writeFileSync(resolve(h.dir, path), before.replace(content, changed));
      assert.equal(runClassifier(h, event(), h.commit()).macosRequired, true, `${path} content`);
      writeFileSync(resolve(h.dir, path), before.replaceAll("0.1.4", "invalid"));
      assert.equal(
        runClassifier(h, event(), h.commit()).macosRequired,
        true,
        `${path} invalid version`,
      );
    } finally {
      rmSync(h.dir, { recursive: true, force: true });
    }
  }
});

test("changelog content, added/deleted files, diagnostic authorization and malformed commands", () => {
  const h = history();
  try {
    h.git("checkout", "-q", h.base);
    writeFileSync(resolve(h.dir, "CHANGELOG.md"), "# New release\n");
    assert.equal(runClassifier(h, event(), h.commit()).isReleaseOnly, true);
    writeFileSync(resolve(h.dir, "new-file"), "extra source");
    assert.equal(runClassifier(h, event(), h.commit()).macosRequired, true);
    h.git("checkout", "-q", h.base);
    h.git("rm", "source.rs");
    assert.equal(runClassifier(h, event(), h.commit()).macosRequired, true);
  } finally {
    rmSync(h.dir, { recursive: true, force: true });
  }
  /** @param {import("../contracts.js").Needs} needs @param {string[]} args */
  const invoke = (needs, args = []) =>
    spawnSync("node", [resolve(root, ".github/job-results.mjs"), ...args], {
      env: { ...process.env, NEEDS: JSON.stringify(needs) },
      encoding: "utf8",
    });
  assert.notEqual(invoke({}).status, 0);
  assert.notEqual(
    invoke({
      policy: { result: "success", outputs: { macosRequired: "false", diagnostic: "true" } },
      "mac-proof": { result: "skipped" },
    }).status,
    0,
  );
});

test("production event adapter emits classifier outputs and unreadable PR inputs require the Mac lane", () => {
  const ci = workflows().find((workflow) => workflow.document.name === "ci");
  assert.ok(ci);
  const h = history();
  try {
    /** @type {[string,boolean][]} */
    const cases = [
      [JSON.stringify(event()), false],
      ["{broken", true],
    ];
    for (const [payload, required] of cases) {
      const path = resolve(h.dir, ".git/ci-event.json");
      const output = resolve(h.dir, ".git/github-output");
      writeFileSync(path, payload);
      writeFileSync(output, "");
      const invoked = spawnSync("node", [resolve(root, ".github/ci-policy.mjs")], {
        cwd: h.dir,
        env: {
          ...process.env,
          EVENT_NAME: "pull_request",
          GITHUB_EVENT_PATH: path,
          GITHUB_OUTPUT: output,
          BASE_SHA: h.base,
          HEAD_SHA: h.version,
          DIAGNOSTIC: "false",
        },
        encoding: "utf8",
      });
      assert.equal(invoked.status, 0, invoked.stderr);
      // ci.yml's policy job re-exports these step outputs by name; evaluate its real mapping
      // over what the adapter wrote, so a key renamed on either side fails here.
      const written = Object.fromEntries(
        readFileSync(output, "utf8")
          .trim()
          .split("\n")
          .map((line) => line.split("=")),
      );
      /** @type {Record<string, import("../contracts.js").Json>} */
      const exported = Object.fromEntries(
        Object.entries(ci.document.jobs.policy.outputs ?? {}).map(([key, expression]) => [
          key,
          evaluate(expression, { steps: { policy: { outputs: written } } }),
        ]),
      );
      assert.deepEqual(exported, {
        macosRequired: String(required),
        isReleaseOnly: String(!required),
        diagnostic: "false",
      });
    }
    const consumed = new Set(
      [...readFileSync(ci.file, "utf8").matchAll(/needs\.policy\.outputs\.(\w+)/g)].map(
        (match) => match[1],
      ),
    );
    assert.ok(consumed.size > 0);
    for (const key of consumed) assert.ok(key in (ci.document.jobs.policy.outputs ?? {}), key);
  } finally {
    rmSync(h.dir, { recursive: true, force: true });
  }
});

test("result commands reject malformed roots and outputs before deriving skip permissions", () => {
  for (const needs of [
    null,
    [],
    { policy: { result: "success", outputs: { macosRequired: false } } },
    { policy: { result: ["success"] } },
  ]) {
    const refused = spawnSync("node", [resolve(root, ".github/job-results.mjs")], {
      env: { ...process.env, NEEDS: JSON.stringify(needs) },
      encoding: "utf8",
    });
    assert.notEqual(refused.status, 0);
    assert.match(refused.stderr, /NEEDS must be|invalid outputs|invalid outcome/);
    assert.doesNotMatch(refused.stderr, /TypeError/);
  }
});

test("release carriers reject every non-successful Darwin proof using the actual result command", () => {
  for (const result of ["success", "failure", "cancelled", "skipped", undefined]) {
    const run = spawnSync("node", [resolve(root, ".github/job-results.mjs")], {
      env: { ...process.env, NEEDS: JSON.stringify({ darwin: { result } }) },
      encoding: "utf8",
    });
    assert.equal(run.status === 0, result === "success");
  }
});

test("target-specific Cargo and path-sourced Python dependencies preserve their non-version content", () => {
  const cases = [
    [
      "Cargo.toml",
      '[workspace.package]\nversion="0.1.4"\n[target.\'cfg(unix)\'.dependencies]\nlocal={path="crates/local",version="=0.1.4",features=["old"]}\n',
      'features=["old"]',
      'features=["new"]',
    ],
    [
      "sdks/python/pyproject.toml",
      '[project]\nname="example"\nversion="0.1.4"\ndependencies=["local==0.1.4"]\n[tool.uv.sources]\nlocal={path="../local",editable=true}\n',
      "editable=true",
      "editable=false",
    ],
  ];
  for (const [path, before, content, changed] of cases) {
    const h = history();
    try {
      h.git("checkout", "-q", h.base);
      mkdirSync(dirname(resolve(h.dir, path)), { recursive: true });
      writeFileSync(resolve(h.dir, path), before);
      h.base = h.commit();
      writeFileSync(resolve(h.dir, path), before.replaceAll("0.1.4", "0.1.5"));
      assert.equal(runClassifier(h, event(), h.commit()).isReleaseOnly, true, path);
      writeFileSync(resolve(h.dir, path), before.replace(content, changed));
      assert.equal(runClassifier(h, event(), h.commit()).macosRequired, true, path);
      if (path === "Cargo.toml") {
        writeFileSync(resolve(h.dir, path), before.replace('version="=0.1.4"', 'version="0.1.5"'));
        assert.equal(
          runClassifier(h, event(), h.commit()).macosRequired,
          true,
          "dependency operator changes require Mac",
        );
      }
    } finally {
      rmSync(h.dir, { recursive: true, force: true });
    }
  }
});

test("the production adapter emits true diagnostic authorization for an explicit manual run", () => {
  const h = history();
  try {
    const path = resolve(h.dir, ".git/manual.json");
    const output = resolve(h.dir, ".git/manual-output");
    writeFileSync(path, "{}");
    writeFileSync(output, "");
    const invoked = spawnSync("node", [resolve(root, ".github/ci-policy.mjs")], {
      cwd: h.dir,
      env: {
        ...process.env,
        EVENT_NAME: "workflow_dispatch",
        GITHUB_EVENT_PATH: path,
        GITHUB_OUTPUT: output,
        DIAGNOSTIC: "true",
      },
      encoding: "utf8",
    });
    assert.equal(invoked.status, 0, invoked.stderr);
    assert.match(readFileSync(output, "utf8"), /diagnostic=true\n/);
    assert.match(readFileSync(output, "utf8"), /macosRequired=false\n/);
  } finally {
    rmSync(h.dir, { recursive: true, force: true });
  }
});

test("malformed admitted manifest structures fail closed at the actual classifier boundary", () => {
  const cases = [
    ["npm/cli/package.json", '{"name":"@onebudgetspec/cli","version":"0.1.4"}', "[]"],
    [
      "npm/cli/package.json",
      '{"name":"@onebudgetspec/cli","version":"0.1.4"}',
      '{"name":42,"version":"0.1.5"}',
    ],
    [
      "bun.lock",
      '{"workspaces":{"npm/cli":{"name":"@onebudgetspec/cli","version":"0.1.4"}}}',
      '{"workspaces":[]}',
    ],
    [
      "bun.lock",
      '{"workspaces":{"npm/cli":{"name":"@onebudgetspec/cli","version":"0.1.4"}}}',
      '{"workspaces":{"npm/cli":42}}',
    ],
    ["Cargo.toml", '[workspace.package]\nversion="0.1.4"\n', '[workspace]\npackage="bad"\n'],
    ["Cargo.toml", '[workspace.package]\nversion="0.1.4"\n', "target=[]\n"],
    ["Cargo.toml", '[workspace.package]\nversion="0.1.4"\n', "dependencies=[]\n"],
    [
      "sdks/python/pyproject.toml",
      '[project]\nname="example"\nversion="0.1.4"\n',
      "[project]\ndependencies=[42]\n",
    ],
    [
      "sdks/python/pyproject.toml",
      '[project]\nname="example"\nversion="0.1.4"\n',
      "[tool.uv]\nsources=[]\n",
    ],
    [
      "Cargo.lock",
      'version=4\n[[package]]\nname="local"\nversion="0.1.4"\n',
      "version=4\npackage=[42]\n",
    ],
    // A version-only edit whose local-source claim is not a path is not admitted as local.
    ...[0, 42, ""].map((path) => {
      const manifest = (/** @type {string} */ v) =>
        `[project]\nname="example"\nversion="${v}"\ndependencies=["dep==${v}"]\n[tool.uv.sources]\ndep={path=${JSON.stringify(path)}}\n`;
      return ["sdks/python/pyproject.toml", manifest("0.1.4"), manifest("0.1.5")];
    }),
    ...["editable", "virtual", "directory"].map((key) => {
      const lock = (/** @type {string} */ v) =>
        `version=1\n[[package]]\nname="local"\nversion="${v}"\nsource={${key}=42}\n`;
      return ["uv.lock", lock("0.1.4"), lock("0.1.5")];
    }),
  ];
  for (const [path, before, after] of cases) {
    const h = history();
    try {
      h.git("checkout", "-q", h.base);
      mkdirSync(dirname(resolve(h.dir, path)), { recursive: true });
      writeFileSync(resolve(h.dir, path), before);
      h.base = h.commit();
      writeFileSync(resolve(h.dir, path), after);
      assert.equal(runClassifier(h, event(), h.commit()).macosRequired, true, path);
    } finally {
      rmSync(h.dir, { recursive: true, force: true });
    }
  }
  const h = history();
  try {
    const malformed = event();
    Reflect.set(malformed.pull_request.head, "ref", 42);
    const result = runClassifier(h, malformed);
    assert.equal(result.macosRequired, true);
    assert.match(result.reason ?? "", /identity not established/);
  } finally {
    rmSync(h.dir, { recursive: true, force: true });
  }
});

test("a release written by the repository's own version tool is release-only at every place it owns", () => {
  /** @param {string[]} args @param {string} code */
  const tool = (code, ...args) =>
    execFileSync(
      "uv",
      [
        ...["run", "--quiet", "--frozen", "--no-sync", "--package", "onebudgetspec-repo-checks"],
        ...["python", "-c", code, ...args],
      ],
      { cwd: root, encoding: "utf8" },
    );
  // The places come from versions.py, so a place added there that this classifier does not
  // admit fails here rather than turning every later release pull request into an ordinary one.
  /** @type {string[]} */
  const owned = JSON.parse(
    tool(
      "import json; from repo_checks.versions import WORKSPACE, places; " +
        "print(json.dumps(sorted({p.path for p in [WORKSPACE, *places()]})))",
    ),
  );
  assert.ok(owned.length > 5 && owned.includes("bun.lock"));
  const h = history();
  try {
    for (const path of owned) {
      mkdirSync(dirname(resolve(h.dir, path)), { recursive: true });
      writeFileSync(resolve(h.dir, path), readFileSync(resolve(root, path)));
    }
    h.base = h.commit();
    tool(
      "import sys; from pathlib import Path; from repo_checks.versions import main; " +
        "sys.exit(main(['set', '987.65.4'], Path(sys.argv[1])))",
      h.dir,
    );
    const written = h.git("diff", "--name-only", "HEAD").split("\n").sort();
    assert.deepEqual(written, owned);
    const policy = runClassifier(h, event(), h.commit());
    assert.equal(policy.isReleaseOnly, true, policy.reason ?? "no reason");
  } finally {
    rmSync(h.dir, { recursive: true, force: true });
  }
});

test("every budget's saved report reaches budget-results from its one system, on pull requests and pushes to main", () => {
  const model = loadModel();
  assert.deepEqual(auditWiring(model), []);
  const ci = model.workflows[".github/workflows/ci.yml"];
  // A pull request whose Mac proof runs, and one whose proof is skipped: the collector runs in
  // both, after every job that measured, and also when those jobs failed.
  /** @type {[boolean, import("../contracts.js").Needs][]} */
  const plans = [
    [true, {}],
    [false, {}],
    [true, { gate: { result: "failure" }, "mac-proof": { result: "failure" } }],
  ];
  for (const [macosRequired, failed] of plans) {
    const plan = planCollection(ci, "budget-results", { macosRequired }, failed);
    assert.equal(plan.collected, true);
    assert.equal(plan.ran.includes("mac-proof"), macosRequired);
    for (const measuring of ["gate", "mac-proof"])
      assert.ok(plan.after.includes(measuring), measuring);
  }

  // A workflow expression, spelled so no literal reads as a mistyped template.
  const expr = (/** @type {string} */ inner) => ["$", "{{ ", inner, " }}"].join("");
  /** @param {(m: ReturnType<typeof loadModel>) => void} plant @param {RegExp} expected */
  const refuses = (plant, expected) => {
    const planted = structuredClone(model);
    plant(planted);
    const problems = auditWiring(planted);
    assert.ok(
      problems.some((p) => expected.test(p)),
      `${expected}: ${JSON.stringify(problems)}`,
    );
  };
  /** @param {ReturnType<typeof loadModel>} m */
  const jobs = (m, path = ".github/workflows/ci.yml") => m.workflows[path].document.jobs;
  /** @param {ReturnType<typeof loadModel>} m @param {string} job */
  const upload = (m, job) => {
    const step = jobs(m)[job].steps?.find((s) =>
      String(s.uses).startsWith("actions/upload-artifact@"),
    );
    assert.ok(step?.with);
    return step;
  };
  /** @param {ReturnType<typeof loadModel>} m */
  const entry = (m) => {
    const files = m.list.measured;
    const budgets = isRecord(files) ? files[".github/budgets.yaml"] : null;
    const found = isRecord(budgets) ? budgets["onebudgetspec-macos-jobs-per-run"] : null;
    assert.ok(isRecord(found));
    return found;
  };

  refuses((m) => {
    m.budgetsFiles["tools/budgets.yaml"] = ["planted"];
  }, /tools\/budgets.yaml is missing/);
  refuses((m) => {
    m.budgetsFiles[".github/budgets.yaml"].push("planted");
  }, /budget planted is missing/);
  refuses((m) => {
    m.list.not_measured = { "conformance/": "" };
  }, /gives no reason/);
  refuses((m) => {
    m.list.not_measured = ["conformance/"];
  }, /not_measured is not a mapping/);
  refuses((m) => {
    m.list.measured = { "pool-maintenance/budgets.yaml": [] };
  }, /pool-maintenance\/budgets.yaml is not a mapping of budgets/);
  // A check that drops --save-results leaves its job nothing to upload, and a cached target
  // replays only the files its outputs name.
  refuses((m) => {
    const target = m.projects["github-workflows"].budgets;
    target.commands = target.commands.map((c) => c.replace(/ --save-results \S+/, ""));
  }, /github-workflows:budgets does not save its report/);
  refuses((m) => {
    m.justfile = m.justfile.replace(" --save-results budget-reports/root.json", "");
  }, /justfile: .* does not save its report/);
  refuses((m) => {
    const target = m.projects["onebudgetspec-e2e"].budgets;
    target.cache = true;
    target.outputs = [];
  }, /onebudgetspec-e2e:budgets is cached but its outputs do not name/);
  refuses((m) => {
    m.list.measured = structuredClone(m.list.measured);
    entry(m).report = "budget-reports/elsewhere.json";
  }, /saves budget-reports\/github-workflows.json, not/);
  // A failed check's figures are collected too, so the upload must also run after a failure.
  for (const job of ["gate", "mac-proof"]) {
    refuses(
      (m) => {
        const steps = jobs(m)[job].steps ?? [];
        steps.splice(steps.indexOf(upload(m, job)), 1);
      },
      new RegExp(`^${job} measures budgets but uploads no`),
    );
    refuses(
      (m) => {
        upload(m, job).if = "success()";
      },
      new RegExp(`^${job}'s upload is skipped after a failure`),
    );
  }
  refuses((m) => {
    delete upload(m, "gate").if;
  }, /gate's upload is skipped after a failure/);
  // One system for each budget, and no other system's report where the collector reads.
  refuses((m) => {
    delete entry(m).system;
  }, /jobs-per-run names no system/);
  refuses((m) => {
    entry(m).system = ["linux-x86_64", "windows-x86_64"];
  }, /jobs-per-run names 2 systems/);
  refuses((m) => {
    const step = upload(m, "gate");
    if (step.with) step.with.name = `budget-check-results-gate-${expr("matrix.os")}`;
  }, /budget-results would read .* from gate on windows-x86_64/);
  refuses((m) => {
    const step = upload(m, "mac-proof");
    if (step.with) step.with.name = "budget-check-results-mac-proof";
  }, /budget-results would read .* from mac-proof on macos-aarch64/);
  refuses((m) => {
    entry(m).upload = "budget-check-other-gate";
  }, /budget-check-other-gate is not read by budget-results/);
  refuses((m) => {
    entry(m).target = "onebudgetspec-e2e:budgets";
  }, /onebudgetspec-e2e:budgets's check does not select it/);
  // The collector waits for every measuring job, however each ended, and nothing waits for it.
  refuses((m) => {
    jobs(m)["budget-results"].needs = ["gate"];
  }, /does not wait for mac-proof/);
  refuses((m) => {
    jobs(m)["budget-results"].needs = ["gate"];
  }, /budget-results may run before mac-proof/);
  refuses((m) => {
    jobs(m)["budget-results"].if = "github.event_name == 'pull_request'";
  }, /budget-results is skipped on a pull request/);
  refuses((m) => {
    const check = jobs(m).check;
    check.needs = [...(Array.isArray(check.needs) ? check.needs : []), "budget-results"];
  }, /ci.yml: check waits for budget-results/);
  // Collect-only, those three permissions alone, reading every listed upload.
  for (const workflow of [".github/workflows/ci.yml", ".github/workflows/budget-history.yml"]) {
    refuses(
      (m) => {
        jobs(m, workflow)["budget-results"].permissions = {
          contents: "write",
          actions: "read",
          "pull-requests": "write",
        };
      },
      new RegExp(`${workflow}: budget-results must hold exactly`),
    );
    refuses(
      (m) => {
        const steps = jobs(m, workflow)["budget-results"].steps ?? [];
        const action = steps.find((s) => String(s.uses).startsWith("nickderobertis/"));
        if (action?.with) action.with["collect-only"] = false;
      },
      new RegExp(`${workflow}: budget-results is not collect-only`),
    );
    refuses(
      (m) => {
        const steps = jobs(m, workflow)["budget-results"].steps ?? [];
        const action = steps.find((s) => String(s.uses).startsWith("nickderobertis/"));
        if (action?.with) action.with["saved-results-artifacts"] = "budget-check-results-gate";
      },
      new RegExp(`${workflow}: budget-results does not read`),
    );
    refuses(
      (m) => {
        jobs(m, workflow)["budget-results"].steps?.push({ run: "just budgets" });
      },
      new RegExp(`${workflow}: budget-results runs a command`),
    );
  }
  // Each push to main collects alone, in a group of its own at the workflow and at the job.
  const base = ".github/workflows/budget-history.yml";
  refuses((m) => {
    m.workflows[base].document.concurrency = {
      group: "budget-history",
      "cancel-in-progress": false,
    };
  }, /budget-history.yml: two pushes to main share or cancel one workflow concurrency group/);
  refuses((m) => {
    jobs(m, base)["budget-results"].concurrency = { group: `budget-report-${expr("github.ref")}` };
  }, /budget-history.yml: two pushes to main share or cancel one job concurrency group/);
  refuses((m) => {
    jobs(m, base)["budget-results"].concurrency = {
      group: `budget-report-${expr("github.sha")}`,
      "cancel-in-progress": true,
    };
  }, /budget-history.yml: two pushes to main share or cancel one job/);
  refuses((m) => {
    jobs(m, base)["budget-results"].needs = ["build"];
    jobs(m, base).build = { "runs-on": "ubuntu-latest", steps: [] };
  }, /budget-results waits for other jobs/);
  refuses((m) => {
    m.workflows[base].document.on = { push: { branches: ["release"] } };
  }, /budget-history.yml does not run on pushes to main/);
  // ci.yml cancels a push's run when the next arrives, so its collector must not run on one.
  refuses((m) => {
    jobs(m)["budget-results"].if = expr("always()");
  }, /ci.yml: two pushes to main share or cancel one workflow concurrency group/);
  assert.ok(LIST.endsWith("budget-sources.yaml"));
});

test("workflows whose concurrency, permissions or step conditions the audit cannot read are refused", () => {
  /** @param {Record<string, unknown>} workflow @param {Record<string, unknown>} job @param {RegExp} expected */
  const refused = (workflow, job, expected) =>
    assert.throws(
      () =>
        assertWorkflow({
          on: "push",
          ...workflow,
          jobs: { collect: { "runs-on": "ubuntu-latest", ...job } },
        }),
      expected,
    );
  refused({ concurrency: { "cancel-in-progress": false } }, {}, /unresolved workflow concurrency/);
  refused({}, { concurrency: 42 }, /unresolved job collect concurrency/);
  refused({}, { concurrency: { group: "g", "cancel-in-progress": [] } }, /job collect concurrency/);
  refused({}, { permissions: { contents: 1 } }, /unresolved collect.permissions/);
  refused({}, { steps: [{ if: ["always()"] }] }, /unresolved step collect.if/);
  assertWorkflow({
    on: "push",
    concurrency: { group: "g", "cancel-in-progress": false },
    jobs: {
      collect: {
        "runs-on": "ubuntu-latest",
        permissions: { contents: "read" },
        steps: [{ if: "always()" }],
      },
    },
  });
});
