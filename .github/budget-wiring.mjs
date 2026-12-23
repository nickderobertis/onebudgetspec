// Holds `.github/budget-sources.yaml` to what CI does: every budgets file and budget listed, each
// measured by a check that saves its report and a job that uploads it whatever the check said,
// on one system, and collected by `budget-results` after every measuring job on pull requests
// and alone on each push to main. `auditWiring` returns each problem; empty means it holds.
// Which budgets a check selects is the binary's own answer (`onebudgetspec list`), never a copy
// of its flags or selection rules.

import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { parse } from "yaml";
import { evaluate, expand, resolveRun, root, triggered } from "./workflow-graph.mjs";
import { assertWorkflow, isRecord } from "./workflow-input.mjs";

/**
 * @typedef {{ commands: string[], cache?: boolean, outputs: string[], dependsOn: string[] }} Target
 * @typedef {{ file: string, id: string }} Selected
 * @typedef {{
 *   list: Record<string, unknown>,
 *   budgetsFiles: Record<string, string[]>,
 *   projects: Record<string, Record<string, Target>>,
 *   targetDefaults: Record<string, { cache?: boolean }>,
 *   selections: Record<string, Selected[]>,
 *   justfile: string,
 *   workflows: Record<string, import("./contracts.js").Workflow>,
 * }} Model
 */

export const LIST = ".github/budget-sources.yaml";
export const REPORTS = "budget-reports/";
const RESULTS = ["success", "failure", "cancelled", "skipped"];
const PERMISSIONS = { contents: "read", actions: "read", "pull-requests": "write" };
const ACTION = "nickderobertis/onebudgetspec-github-action@";
const SAVE = "--save-results";
const PR = { event_name: "pull_request", event: { pull_request: { number: 1 } } };
const PUSH = { event_name: "push", ref: "refs/heads/main", event: {} };

/** The arguments a command line gives `onebudgetspec check`, or null when it runs none. @param {string} line */
export function checkArgs(line) {
  const tokens = line.split(/\s+/).filter(Boolean);
  const at = tokens.findIndex(
    (token, i) =>
      token === "check" &&
      (tokens[i - 1] === "onebudgetspec" ||
        (tokens[i - 1] === "--" && tokens[i - 2] === "onebudgetspec")),
  );
  if (at < 0) return null;
  const args = tokens.slice(at + 1);
  const end = args.findIndex((token) => /^[;&|]/.test(token));
  return end < 0 ? args : args.slice(0, end);
}

/** The report a check's arguments save, if any. @param {string[]} args */
function reportOf(args) {
  const at = args.indexOf(SAVE);
  return at < 0 ? undefined : args[at + 1];
}

/** @param {string} path @param {unknown} value @returns {string[]} */
function strings(path, value) {
  if (value === undefined) return [];
  if (!Array.isArray(value) || !value.every((item) => typeof item === "string"))
    throw new Error(`${path} must be a list of strings; fix it there`);
  return value;
}

/** @param {string} path @param {unknown} value @returns {boolean | undefined} */
function flag(path, value) {
  if (value !== undefined && typeof value !== "boolean")
    throw new Error(`${path} must be true or false; fix it there`);
  return value;
}

/** An Nx target, validated where the audit reads it. @param {string} path @param {unknown} raw @returns {Target} */
function targetOf(path, raw) {
  if (!isRecord(raw)) throw new Error(`${path} is not a target mapping; fix it there`);
  const options = raw.options ?? {};
  if (!isRecord(options)) throw new Error(`${path}.options is not a mapping; fix it there`);
  const command = options.command;
  if (command !== undefined && typeof command !== "string")
    throw new Error(`${path}.options.command must be a string; fix it there`);
  return {
    commands:
      command === undefined ? strings(`${path}.options.commands`, options.commands) : [command],
    cache: flag(`${path}.cache`, raw.cache),
    outputs: strings(`${path}.outputs`, raw.outputs),
    dependsOn: prerequisites(`${path}.dependsOn`, raw.dependsOn),
  };
}

/** A target's string prerequisites. @param {string} path @param {unknown} value @returns {string[]} */
function prerequisites(path, value) {
  if (value === undefined) return [];
  if (!Array.isArray(value) || !value.every((dep) => typeof dep === "string" || isRecord(dep)))
    throw new Error(`${path} must list target names or target mappings; fix it there`);
  // Object-form prerequisites name other projects' targets by pattern; the audit follows
  // only the string form, which every budgets target here uses.
  return value.filter((dep) => typeof dep === "string");
}

/** The budgets `onebudgetspec list` reports for these arguments. @param {string} binary @param {string} dir @param {string[]} args @returns {Selected[]} */
function listed(binary, dir, args) {
  let output;
  try {
    output = execFileSync(binary, ["list", ...args, "--output", "json"], {
      cwd: dir,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (error) {
    throw new Error(`onebudgetspec list ${args.join(" ")} failed: ${String(error)}`);
  }
  const document = JSON.parse(output);
  if (!isRecord(document) || document.schema_version !== 1 || !Array.isArray(document.budgets))
    throw new Error(`onebudgetspec list ${args.join(" ")} gave no list-report; rebuild the binary`);
  return document.budgets.map((budget) => {
    if (!isRecord(budget) || typeof budget.id !== "string" || typeof budget.file !== "string")
      throw new Error(`onebudgetspec list ${args.join(" ")} gave a budget with no id or file`);
    return { file: budget.file.replaceAll("\\", "/"), id: budget.id };
  });
}

/** This checkout's binary: ONEBUDGETSPEC_BIN, else `cargo build`'s. */
export function binary(dir = root) {
  return (
    process.env.ONEBUDGETSPEC_BIN ??
    resolve(
      dir,
      "target/debug",
      process.platform === "win32" ? "onebudgetspec.exe" : "onebudgetspec",
    )
  );
}

/** The repository as the audit reads it: tracked and new files, and the binary's selections. */
export function loadModel(dir = root, bin = binary(dir)) {
  /** @param {string} path */
  const read = (path) => readFileSync(resolve(dir, path), "utf8");
  /** @param {string[]} patterns */
  const files = (...patterns) =>
    execFileSync(
      "git",
      ["ls-files", "--cached", "--others", "--exclude-standard", "--", ...patterns],
      { cwd: dir, encoding: "utf8" },
    )
      .split("\n")
      .filter(Boolean);

  const list = parse(read(LIST));
  if (!isRecord(list)) throw new Error(`${LIST} is not a mapping; fix it there`);
  for (const section of ["measured", "not_measured"])
    if (list[section] !== undefined && !isRecord(list[section]))
      throw new Error(`${LIST}: ${section} is not a mapping; fix it there`);
  const excluded = isRecord(list.not_measured) ? Object.keys(list.not_measured) : [];

  /** @type {Model["projects"]} */
  const projects = {};
  for (const path of files("project.json", "**/project.json")) {
    const project = JSON.parse(read(path));
    if (!isRecord(project) || typeof project.name !== "string")
      throw new Error(`${path} names no project; give it a "name"`);
    const targets = project.targets ?? {};
    if (!isRecord(targets)) throw new Error(`${path}: targets is not a mapping; fix it there`);
    projects[project.name] = Object.fromEntries(
      Object.entries(targets).map(([name, raw]) => [name, targetOf(`${path}: ${name}`, raw)]),
    );
  }

  const nx = JSON.parse(read("nx.json"));
  const defaults = isRecord(nx) ? (nx.targetDefaults ?? {}) : null;
  if (!isRecord(defaults))
    throw new Error("nx.json: targetDefaults is not a mapping; fix it there");
  /** @type {Model["targetDefaults"]} */
  const targetDefaults = {};
  for (const [name, raw] of Object.entries(defaults)) {
    if (!isRecord(raw)) throw new Error(`nx.json: targetDefaults.${name} is not a mapping`);
    targetDefaults[name] = { cache: flag(`nx.json: targetDefaults.${name}.cache`, raw.cache) };
  }

  /** @type {Model["budgetsFiles"]} */
  const budgetsFiles = {};
  const paths = files("budgets.yaml", "**/budgets.yaml", "budgets.yml", "**/budgets.yml");
  const measured = paths.filter((path) => !excluded.some((prefix) => path.startsWith(prefix)));
  for (const path of paths) budgetsFiles[path] = [];
  if (measured.length)
    for (const { file, id } of listed(bin, dir, measured)) budgetsFiles[file]?.push(id);

  /** @type {Model["selections"]} */
  const selections = {};
  for (const [project, targets] of Object.entries(projects))
    for (const [name, target] of Object.entries(targets))
      for (const command of target.commands) {
        const args = checkArgs(command);
        if (!args) continue;
        const at = args.indexOf(SAVE);
        selections[`${project}:${name}`] = listed(
          bin,
          dir,
          at < 0 ? args : [...args.slice(0, at), ...args.slice(at + 2)],
        );
      }

  /** @type {Model["workflows"]} */
  const workflows = {};
  for (const path of files(".github/workflows/*.yml", ".github/workflows/*.yaml")) {
    const document = parse(read(path));
    assertWorkflow(document);
    workflows[path] = { file: resolve(dir, path), document };
  }
  return {
    list,
    budgetsFiles,
    projects,
    targetDefaults,
    selections,
    justfile: read("justfile"),
    workflows,
  };
}

/** The runner's system, as the list names systems. @param {string} label */
export function systemOf(label) {
  const arm = /-arm\b|arm64/.test(label);
  if (label.startsWith("ubuntu-")) return arm ? "linux-aarch64" : "linux-x86_64";
  if (label.startsWith("windows-")) return arm ? "windows-aarch64" : "windows-x86_64";
  if (label.startsWith("macos-"))
    return /^macos-1[0-3]\b/.test(label) ? "macos-x86_64" : "macos-aarch64";
  throw new Error(`unknown runner ${label}; name its system in budget-wiring.mjs`);
}

/** A string with every `${{ }}` evaluated. @param {unknown} input @param {import("./contracts.js").Context} context */
function render(input, context) {
  if (typeof input !== "string") return input;
  if (/^\s*\$\{\{[\s\S]*\}\}\s*$/.test(input) && (input.match(/\$\{\{/g) ?? []).length === 1)
    return evaluate(input, context);
  return input.replace(/\$\{\{(.*?)\}\}/g, (_, expression) =>
    String(evaluate(expression, context)),
  );
}

/** Whether a condition holds, defaulting as GitHub does. @param {unknown} condition @param {import("./contracts.js").Context} context */
function holds(condition, context) {
  if (typeof condition === "boolean") return condition;
  let source = String(condition ?? "success()")
    .replace(/^\s*\$\{\{/, "")
    .replace(/\}\}\s*$/, "");
  if (!/\b(always|success|failure|cancelled)\(/.test(source)) source = `success() && (${source})`;
  return Boolean(evaluate(source, context));
}

/** Whether two pushes to main get two groups, neither cancelling the other. @param {import("./contracts.js").Concurrency | undefined} concurrency @param {unknown} workflow */
function separatesPushes(concurrency, workflow) {
  const group = typeof concurrency === "string" ? concurrency : concurrency?.group;
  if (group === undefined) return false;
  if (typeof concurrency === "object" && String(concurrency["cancel-in-progress"]) !== "false")
    return false;
  const [first, second] = ["1111111", "2222222"].map((sha) =>
    String(render(group, { github: { ...PUSH, sha, workflow } })),
  );
  return first !== second;
}

/** @param {import("./contracts.js").Job} job */
function needsOf(job) {
  return typeof job.needs === "string" ? [job.needs] : (job.needs ?? []);
}

/** Nx targets a justfile recipe reaches, as `project:target`, and its own lines. @param {Model} model @param {string} recipe */
function recipeReach(model, recipe) {
  /** @type {Map<string, { deps: string[], body: string[] }>} */
  const recipes = new Map();
  /** @type {{ deps: string[], body: string[] } | undefined} */
  let current;
  for (const line of model.justfile.split("\n")) {
    const header = /^([a-z][\w-]*)((?:\s+[^\s:]+)*)\s*:(?!=)\s*(.*)$/.exec(line);
    if (header) {
      current = { deps: header[3].split(/\s+/).filter((d) => /^[a-z][\w-]*$/.test(d)), body: [] };
      recipes.set(header[1], current);
    } else if (/^\s+\S/.test(line) && current) current.body.push(line);
    else if (!/^\s*(#|$)/.test(line)) current = undefined;
  }
  /** @type {Set<string>} */
  const targets = new Set();
  /** @type {string[]} */
  const lines = [];
  const seen = new Set();
  /** @param {string} name */
  const walk = (name) => {
    if (seen.has(name)) return;
    seen.add(name);
    const found = recipes.get(name);
    if (!found) throw new Error(`just ${name} is no recipe in the justfile`);
    found.deps.forEach(walk);
    for (const line of found.body) {
      lines.push(line);
      for (const [, called] of line.matchAll(/\bjust\s+([a-z][\w-]*)/g)) walk(called);
      const nx = /\bnx\s+(?:affected|run-many)\b(.*)/.exec(line);
      if (!nx) continue;
      const tokens = nx[1].split(/\s+/).filter(Boolean);
      /** @param {string[]} flags */
      const values = (...flags) => {
        const at = tokens.findIndex((t) => flags.includes(t));
        if (at < 0) return null;
        const out = [];
        for (let i = at + 1; i < tokens.length && !tokens[i].startsWith("-"); i++)
          out.push(tokens[i]);
        return out;
      };
      const wanted = values("-t", "--targets") ?? [];
      const only = values("-p", "--projects");
      for (const [project, defined] of Object.entries(model.projects))
        for (const target of wanted)
          if (target in defined && (!only || only.includes(project)))
            targets.add(`${project}:${target}`);
    }
  };
  walk(recipe);
  // A reached target's own prerequisites run too.
  for (const key of [...targets]) {
    const [project, target] = key.split(":");
    for (const dep of model.projects[project]?.[target]?.dependsOn ?? [])
      if (!dep.startsWith("^")) targets.add(dep.includes(":") ? dep : `${project}:${dep}`);
  }
  return { targets, lines };
}

/** The measuring targets a job's steps reach, and its last measuring step. @param {Model} model @param {import("./contracts.js").Job} job */
function measuring(model, job) {
  /** @type {Set<string>} */
  const reached = new Set();
  let last = -1;
  (job.steps ?? []).forEach((step, index) => {
    const run = String(step.run ?? "");
    let measures = run.split("\n").some((line) => checkArgs(line));
    for (const [, recipe] of run.matchAll(/(?:^|[\s;&|])just\s+([a-z][\w-]*)/g)) {
      const found = recipeReach(model, recipe);
      for (const key of found.targets)
        if (key in model.selections) {
          reached.add(key);
          measures = true;
        }
      if (found.lines.some((line) => checkArgs(line))) measures = true;
    }
    if (measures) last = index;
  });
  return { reached, last };
}

/** The step uploading a job's reports after its last measuring step. @param {import("./contracts.js").Job} job @param {number} after */
function uploadStep(job, after) {
  return (job.steps ?? []).find(
    (step, index) =>
      index > after &&
      String(step.uses ?? "").startsWith("actions/upload-artifact@") &&
      isRecord(step.with) &&
      String(step.with.path ?? "").startsWith(REPORTS.replace(/\/$/, "")),
  );
}

/** @param {string} pattern */
function glob(pattern) {
  return new RegExp(`^${pattern.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replaceAll("*", ".*")}$`);
}

/** The list's entries, each a record of what it names. @param {Record<string, unknown>} measured */
function entriesOf(measured) {
  return Object.entries(measured).flatMap(([file, budgets]) =>
    Object.entries(isRecord(budgets) ? budgets : {}).map(([id, raw]) => ({
      file,
      id,
      entry: isRecord(raw) ? raw : {},
    })),
  );
}

/** Every way the repository departs from its list. @param {Model} model @returns {string[]} */
export function auditWiring(model) {
  /** @type {string[]} */
  const problems = [];
  const list = model.list;
  for (const key of ["workflow", "base_push_workflow", "collector", "saved_results"])
    if (typeof list[key] !== "string") return [`${LIST} names no ${key}`];
  const workflowPath = String(list.workflow);
  const collector = String(list.collector);
  const pattern = glob(String(list.saved_results));
  for (const section of ["measured", "not_measured"])
    if (list[section] !== undefined && !isRecord(list[section]))
      return [`${LIST}: ${section} is not a mapping`];
  const measured = isRecord(list.measured) ? list.measured : {};
  const notMeasured = isRecord(list.not_measured) ? list.not_measured : {};
  for (const [file, budgets] of Object.entries(measured)) {
    if (!isRecord(budgets)) problems.push(`${LIST}: ${file} is not a mapping of budgets`);
    else
      for (const [id, raw] of Object.entries(budgets))
        if (!isRecord(raw)) problems.push(`${LIST}: ${file}: ${id} is not a mapping`);
  }
  const entries = entriesOf(measured);

  // Every budgets file and budget is listed once, measured or with its reason.
  for (const [file, ids] of Object.entries(model.budgetsFiles)) {
    const excluded = Object.entries(notMeasured).find(([prefix]) => file.startsWith(prefix));
    if (excluded) {
      if (typeof excluded[1] !== "string" || !excluded[1].trim())
        problems.push(`${file}: ${excluded[0]} gives no reason CI does not measure it`);
      if (file in measured) problems.push(`${file} is listed both measured and not measured`);
      continue;
    }
    const listed = measured[file];
    if (!isRecord(listed)) {
      problems.push(`${file} is missing from ${LIST}`);
      continue;
    }
    for (const id of ids)
      if (!(id in listed)) problems.push(`${file}: budget ${id} is missing from ${LIST}`);
  }
  for (const { file, id } of entries)
    if (!model.budgetsFiles[file]?.includes(id))
      problems.push(`${LIST} lists ${file}: ${id}, which no budgets file here holds`);

  // Every command that measures saves its report; a cached target names it in its outputs.
  for (const [project, targets] of Object.entries(model.projects))
    for (const [name, target] of Object.entries(targets))
      for (const command of target.commands) {
        const args = checkArgs(command);
        if (!args) continue;
        const report = reportOf(args);
        if (!report?.startsWith(REPORTS)) {
          problems.push(
            `${project}:${name} does not save its report under ${REPORTS} with ${SAVE}`,
          );
          continue;
        }
        const cached = target.cache ?? model.targetDefaults[name]?.cache ?? false;
        if (cached && !target.outputs.includes(`{workspaceRoot}/${report}`))
          problems.push(`${project}:${name} is cached but its outputs do not name ${report}`);
      }
  for (const line of model.justfile.split("\n")) {
    const args = checkArgs(line);
    if (args && !reportOf(args)?.startsWith(REPORTS))
      problems.push(`justfile: "${line.trim()}" does not save its report with ${SAVE}`);
  }

  // Each listed budget: one system, measured by its target, saved as its report.
  for (const { file, id, entry } of entries) {
    const where = `${file}: ${id}`;
    if (Array.isArray(entry.system))
      problems.push(`${where} names ${entry.system.length} systems; name its one system`);
    else if (typeof entry.system !== "string" || !entry.system)
      problems.push(`${where} names no system; name its one system`);
    const named = {
      target: entry.target,
      report: entry.report,
      job: entry.job,
      upload: entry.upload,
    };
    for (const [key, value] of Object.entries(named))
      if (typeof value !== "string") problems.push(`${where} names no ${key}`);
    const target = String(entry.target);
    const selection = model.selections[target];
    if (!selection) {
      problems.push(`${where}: ${target} is no Nx target that runs a check`);
      continue;
    }
    if (!selection.some((b) => b.file === file && b.id === id))
      problems.push(`${where}: ${target}'s check does not select it`);
    const [project, name] = target.split(":");
    const saved = model.projects[project]?.[name]?.commands
      .map((command) => reportOf(checkArgs(command) ?? []))
      .find(Boolean);
    if (saved !== entry.report)
      problems.push(`${where}: ${target} saves ${saved}, not ${entry.report}`);
    if (typeof entry.upload === "string" && !pattern.test(entry.upload))
      problems.push(
        `${where}: ${entry.upload} is not read by ${collector} (${list.saved_results})`,
      );
  }
  for (const [key, selection] of Object.entries(model.selections))
    for (const b of selection) {
      const listed = entries.find((e) => e.file === b.file && e.id === b.id)?.entry.target;
      if (listed && listed !== key)
        problems.push(`${b.file}: ${b.id} is measured by ${key} too; one upload per budget`);
    }

  const workflow = model.workflows[workflowPath];
  if (!workflow) return [...problems, `${workflowPath} is no workflow here`];
  const jobs = workflow.document.jobs;
  const pr = { ...PR, workflow: workflow.document.name };

  // Every job that measures uploads its reports whatever its check said, and the collector
  // reads each budget only from the job and system the list names for it.
  /** @type {Map<string, ReturnType<typeof measuring>>} */
  const measuringJobs = new Map();
  for (const [path, other] of Object.entries(model.workflows))
    for (const [id, job] of Object.entries(other.document.jobs)) {
      const found = measuring(model, job);
      if (found.last < 0) continue;
      if (path !== workflowPath)
        problems.push(`${path}: ${id} measures budgets outside ${workflowPath}`);
      else measuringJobs.set(id, found);
    }
  for (const [id, found] of measuringJobs) {
    const job = jobs[id];
    const upload = uploadStep(job, found.last);
    if (!upload) {
      problems.push(`${id} measures budgets but uploads no ${REPORTS} after them`);
      continue;
    }
    /** @type {Set<string>} */
    const systems = new Set();
    for (const matrix of expand(job.strategy?.matrix, { github: pr })) {
      const context = { github: pr, matrix };
      for (const result of ["success", "failure"])
        if (!holds(upload.if, { ...context, needs: { measure: { result } } }))
          problems.push(`${id}'s upload is skipped after a ${result}; give it if: always()`);
      const runner = render(job["runs-on"], context);
      const name = String(render(upload.with?.name, context));
      const system = systemOf(String(Array.isArray(runner) ? runner[0] : runner));
      if (!pattern.test(name)) continue;
      systems.add(system);
      for (const key of found.reached)
        for (const b of model.selections[key] ?? []) {
          const entry = entries.find((e) => e.file === b.file && e.id === b.id)?.entry ?? {};
          if (entry.job !== id || entry.system !== system)
            problems.push(
              `${collector} would read ${b.file}: ${b.id} from ${id} on ${system}, not from ${entry.job} on its system ${entry.system}`,
            );
        }
    }
    if (systems.size > 1)
      problems.push(`${id} uploads where ${collector} reads from ${[...systems].join(" and ")}`);
  }
  for (const { file, id, entry } of entries) {
    const found = measuringJobs.get(String(entry.job));
    if (!found) {
      problems.push(
        `${file}: ${id}: ${entry.job} is no job in ${workflowPath} that measures budgets`,
      );
      continue;
    }
    if (!found.reached.has(String(entry.target)))
      problems.push(`${file}: ${id}: ${entry.job} never runs ${entry.target}`);
    const measurer = jobs[String(entry.job)];
    const upload = uploadStep(measurer, found.last);
    const names = expand(measurer.strategy?.matrix, { github: pr }).map((matrix) =>
      String(render(upload?.with?.name, { github: pr, matrix })),
    );
    if (!names.includes(String(entry.upload)))
      problems.push(`${file}: ${id}: ${entry.job} uploads no ${entry.upload}`);
  }

  // The collector: collect-only, after every measuring job however it ended, never waited on.
  /** @param {import("./contracts.js").Job | undefined} job @param {string} where */
  const collects = (job, where) => {
    if (!job) return problems.push(`${where} has no ${collector} job`);
    const granted = isRecord(job.permissions) ? job.permissions : {};
    if (
      Object.keys(granted).length !== Object.keys(PERMISSIONS).length ||
      Object.entries(PERMISSIONS).some(([scope, access]) => granted[scope] !== access)
    )
      problems.push(`${where}: ${collector} must hold exactly ${JSON.stringify(PERMISSIONS)}`);
    const steps = job.steps ?? [];
    if (steps.some((step) => step.run !== undefined))
      problems.push(`${where}: ${collector} runs a command; it only collects`);
    const action = steps.find((step) => String(step.uses ?? "").startsWith(ACTION));
    if (!action) return problems.push(`${where}: ${collector} does not use ${ACTION}`);
    if (String(action.with?.["collect-only"]) !== "true")
      problems.push(`${where}: ${collector} is not collect-only`);
    if (action.with?.["saved-results-artifacts"] !== list.saved_results)
      problems.push(`${where}: ${collector} does not read ${list.saved_results}`);
  };
  const job = jobs[collector];
  collects(job, workflowPath);
  if (job) {
    const needs = needsOf(job);
    for (const id of measuringJobs.keys())
      if (!needs.includes(id))
        problems.push(`${collector} does not wait for ${id}, which measures`);
    /** @type {import("./contracts.js").Needs[]} */
    let combos = [{}];
    for (const need of needs)
      combos = combos.flatMap((row) => RESULTS.map((result) => ({ ...row, [need]: { result } })));
    const skippedWhen = combos.find((outcome) => !holds(job.if, { github: pr, needs: outcome }));
    if (skippedWhen)
      problems.push(
        `${collector} is skipped on a pull request when ${JSON.stringify(skippedWhen)}`,
      );
    // A pull request whose Mac proof runs and one whose proof is skipped, each with its
    // measuring jobs passing and failing: the collector runs after every one that ran.
    const failed = Object.fromEntries(
      [...measuringJobs.keys()].map((id) => [id, { result: "failure" }]),
    );
    for (const macosRequired of [true, false])
      for (const overrides of [{}, failed]) {
        const plan = planCollection(workflow, collector, { macosRequired }, overrides);
        if (!plan.collected)
          problems.push(`${collector} does not run when macosRequired is ${macosRequired}`);
        for (const id of plan.ran)
          if (measuringJobs.has(id) && !plan.after.includes(id))
            problems.push(
              `${collector} may run before ${id} when macosRequired is ${macosRequired}`,
            );
      }
  }
  for (const [path, other] of Object.entries(model.workflows))
    for (const [id, waiting] of Object.entries(other.document.jobs))
      if (needsOf(waiting).includes(collector))
        problems.push(`${path}: ${id} waits for ${collector}`);

  // On each push to main the collector runs alone, in a run no later push cancels or replaces.
  for (const [path, other] of Object.entries(model.workflows)) {
    const found = other.document.jobs[collector];
    if (!found || !triggered(other.document, PUSH)) continue;
    if (!holds(found.if, { github: PUSH, needs: {} })) continue;
    const name = other.document.name;
    if (!separatesPushes(other.document.concurrency, name))
      problems.push(
        `${path}: two pushes to main share or cancel one workflow concurrency group; group by github.sha`,
      );
    if (!separatesPushes(found.concurrency, name))
      problems.push(
        `${path}: two pushes to main share or cancel one job concurrency group; group by github.sha`,
      );
  }
  const basePath = String(list.base_push_workflow);
  const base = model.workflows[basePath];
  if (!base || !triggered(base.document, PUSH))
    problems.push(`${basePath} does not run on pushes to main`);
  else {
    const found = base.document.jobs[collector];
    collects(found, basePath);
    if (found && needsOf(found).length)
      problems.push(`${basePath}: ${collector} waits for other jobs; it runs alone`);
    if (found && !holds(found.if, { github: PUSH, needs: {} }))
      problems.push(`${basePath}: ${collector} is skipped on a push to main`);
  }
  return problems;
}

/**
 * Plans a pull request's run: whether the collector runs, which jobs ran, and the jobs it waits for.
 * @param {import("./contracts.js").Workflow} workflow @param {string} collector
 * @param {import("./contracts.js").Policy} policy @param {import("./contracts.js").Needs} overrides
 */
export function planCollection(workflow, collector, policy, overrides = {}) {
  const run = resolveRun(
    workflow,
    {
      event_name: "pull_request",
      action: "synchronize",
      pull_request: { head: { ref: "feature" } },
    },
    policy,
    overrides,
  );
  const jobs = workflow.document.jobs;
  /** @type {Set<string>} */
  const after = new Set();
  /** @param {string} id */
  const walk = (id) => {
    for (const need of jobs[id] ? needsOf(jobs[id]) : [])
      if (!after.has(need)) {
        after.add(need);
        walk(need);
      }
  };
  walk(collector);
  return {
    collected: collector in run.results && run.results[collector].result !== "skipped",
    ran: Object.entries(run.results)
      .filter(([, outcome]) => outcome.result !== "skipped")
      .map(([id]) => id),
    after: [...after],
  };
}
