// Holds `.github/budget-sources.yaml` to what CI does: every budgets file and budget listed, each
// measured by a check that saves its report and a job that uploads it whatever the check said,
// on one system, and collected by `budget-results` after every measuring job on pull requests
// and alone on each push to main. `auditWiring` returns each problem; empty means it holds.

import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { parse } from "yaml";
import { evaluate, expand, resolveRun, root, triggered } from "./workflow-graph.mjs";
import { assertWorkflow, isRecord } from "./workflow-input.mjs";

/**
 * @typedef {{ system?: unknown, target?: unknown, report?: unknown, job?: unknown, upload?: unknown }} Entry
 * @typedef {{
 *   list: Record<string, unknown>,
 *   budgetsFiles: Record<string, unknown>,
 *   projects: Record<string, { targets: Record<string, Record<string, unknown>> }>,
 *   nx: Record<string, unknown>,
 *   justfile: string,
 *   workflows: Record<string, import("./contracts.js").Workflow>,
 * }} Model
 * @typedef {{ files: string[], ids: string[], labels: string[], excluded: string[], report?: string }} Check
 */

export const LIST = ".github/budget-sources.yaml";
export const REPORTS = "budget-reports/";
const RESULTS = ["success", "failure", "cancelled", "skipped"];
const PERMISSIONS = { contents: "read", actions: "read", "pull-requests": "write" };
const ACTION = "nickderobertis/onebudgetspec-github-action@";
// The check flags that take a value; any other `--flag` stands alone.
const VALUED = new Set([
  "--id",
  "--label",
  "--exclude-label",
  "--save-results",
  "--config",
  "--set",
  "--output",
  "--subjects",
  "--record",
  "--when-load-below",
  "--wait-at-most",
]);

/** The repository as the audit reads it, from the tracked files. */
export function loadModel(dir = root) {
  /** @param {string} path */
  const read = (path) => readFileSync(resolve(dir, path), "utf8");
  /** @param {string[]} patterns */
  const tracked = (...patterns) =>
    execFileSync(
      "git",
      ["ls-files", "--cached", "--others", "--exclude-standard", "--", ...patterns],
      { cwd: dir, encoding: "utf8" },
    )
      .split("\n")
      .filter(Boolean);
  /** @type {Model["projects"]} */
  const projects = {};
  for (const path of tracked("project.json", "**/project.json")) {
    const project = JSON.parse(read(path));
    if (!isRecord(project) || typeof project.name !== "string")
      throw new Error(`${path} names no project; give it a "name"`);
    projects[project.name] = {
      targets: isRecord(project.targets)
        ? /** @type {Record<string, Record<string, unknown>>} */ (project.targets)
        : {},
    };
  }
  /** @type {Model["workflows"]} */
  const workflows = {};
  for (const path of tracked(".github/workflows/*.yml", ".github/workflows/*.yaml")) {
    const document = parse(read(path));
    assertWorkflow(document);
    workflows[path] = { file: resolve(dir, path), document };
  }
  return /** @type {Model} */ ({
    list: parse(read(LIST)),
    budgetsFiles: Object.fromEntries(
      tracked("budgets.yaml", "**/budgets.yaml", "budgets.yml", "**/budgets.yml").map((path) => [
        path,
        parse(read(path)),
      ]),
    ),
    projects,
    nx: JSON.parse(read("nx.json")),
    justfile: read("justfile"),
    workflows,
  });
}

/** The `onebudgetspec check` a command line runs, or null. @param {string} line @returns {Check | null} */
export function parseCheck(line) {
  const tokens = line.split(/\s+/).filter(Boolean);
  const at = tokens.findIndex(
    (token, i) =>
      token === "check" &&
      (tokens[i - 1] === "onebudgetspec" ||
        (tokens[i - 1] === "--" && tokens[i - 2] === "onebudgetspec")),
  );
  if (at < 0) return null;
  /** @type {Check} */
  const check = { files: [], ids: [], labels: [], excluded: [] };
  for (let i = at + 1; i < tokens.length; i++) {
    const token = tokens[i];
    if (!token.startsWith("--")) {
      if (/^[;&|]/.test(token)) break;
      check.files.push(token);
      continue;
    }
    if (!VALUED.has(token)) continue;
    const value = tokens[++i] ?? "";
    if (token === "--id") check.ids.push(value);
    if (token === "--label") check.labels.push(value);
    if (token === "--exclude-label") check.excluded.push(value);
    if (token === "--save-results") check.report = value;
  }
  return check;
}

/** @param {Record<string, unknown>} target @returns {string[]} */
function commands(target) {
  const options = isRecord(target.options) ? target.options : {};
  if (typeof options.command === "string") return [options.command];
  return Array.isArray(options.commands) ? options.commands.map(String) : [];
}

/** Every budget id in a parsed budgets file, with its labels. @param {unknown} document */
function budgetsOf(document) {
  const budgets = isRecord(document) && Array.isArray(document.budgets) ? document.budgets : [];
  return budgets.flatMap((budget) =>
    isRecord(budget) && typeof budget.id === "string"
      ? [{ id: budget.id, labels: Array.isArray(budget.labels) ? budget.labels.map(String) : [] }]
      : [],
  );
}

/** The budgets a check selects, by file. @param {Model} model @param {Check} check */
function selected(model, check) {
  return check.files.flatMap((file) =>
    budgetsOf(model.budgetsFiles[file])
      .filter(
        (b) =>
          (!check.ids.length || check.ids.includes(b.id)) &&
          (!check.labels.length || b.labels.some((l) => check.labels.includes(l))) &&
          !b.labels.some((l) => check.excluded.includes(l)),
      )
      .map((b) => ({ file, id: b.id })),
  );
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

/** The concurrency group two pushes to main resolve to. @param {import("./contracts.js").Concurrency | undefined} concurrency @param {string} workflow */
function pushGroups(concurrency, workflow) {
  const group = typeof concurrency === "string" ? concurrency : concurrency?.group;
  if (group === undefined) return null;
  return ["1111111", "2222222"].map((sha) =>
    String(
      render(group, {
        github: { event_name: "push", sha, ref: "refs/heads/main", workflow, event: {} },
      }),
    ),
  );
}

/** Nx targets a justfile recipe reaches, as `project:target`. @param {Model} model @param {string} recipe */
function recipeTargets(model, recipe) {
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
  const reached = new Set();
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
      /** @param {string} flag */
      const values = (flag) => {
        const at = tokens.findIndex((t) => t === flag || t === `${flag}=`);
        if (at < 0) return null;
        const out = [];
        for (let i = at + 1; i < tokens.length && !tokens[i].startsWith("-"); i++)
          out.push(tokens[i]);
        return out;
      };
      const targets = values("-t") ?? values("--targets") ?? [];
      const only = values("-p") ?? values("--projects");
      for (const [project, { targets: defined }] of Object.entries(model.projects))
        for (const target of targets)
          if (target in defined && (!only || only.includes(project)))
            reached.add(`${project}:${target}`);
    }
  };
  walk(recipe);
  // A reached target's own prerequisites run too.
  for (const key of [...reached]) {
    const [project, target] = key.split(":");
    const depends = model.projects[project]?.targets[target]?.dependsOn;
    for (const dep of Array.isArray(depends) ? depends : [])
      if (typeof dep === "string" && !dep.startsWith("^"))
        reached.add(dep.includes(":") ? dep : `${project}:${dep}`);
  }
  return { targets: reached, lines };
}

/** What a job's steps measure: Nx targets and direct check lines, and its last measuring step. @param {Model} model @param {import("./contracts.js").Job} job @param {Set<string>} targets */
function measuring(model, job, targets) {
  /** @type {Set<string>} */
  const reached = new Set();
  /** @type {string[]} */
  const direct = [];
  let last = -1;
  (job.steps ?? []).forEach((step, index) => {
    const run = String(step.run ?? "");
    let measures = false;
    for (const [, recipe] of run.matchAll(/(?:^|[\s;&|])just\s+([a-z][\w-]*)/g)) {
      const found = recipeTargets(model, recipe);
      for (const key of found.targets)
        if (targets.has(key)) {
          reached.add(key);
          measures = true;
        }
      for (const line of found.lines)
        if (parseCheck(line)) {
          direct.push(line);
          measures = true;
        }
    }
    for (const line of run.split("\n"))
      if (parseCheck(line)) {
        direct.push(line);
        measures = true;
      }
    if (measures) last = index;
  });
  return { reached, direct, last };
}

/** Every Nx target whose command runs a check, by `project:target`. @param {Model} model */
function measuringTargets(model) {
  /** @type {Map<string, { check: Check, target: Record<string, unknown>, name: string }>} */
  const found = new Map();
  for (const [project, { targets }] of Object.entries(model.projects))
    for (const [name, target] of Object.entries(targets))
      for (const command of commands(target)) {
        const check = parseCheck(command);
        if (check) found.set(`${project}:${name}`, { check, target, name });
      }
  return found;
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

/** Every way the repository departs from its list. @param {Model} model @returns {string[]} */
export function auditWiring(model) {
  /** @type {string[]} */
  const problems = [];
  const list = model.list;
  if (!isRecord(list)) return [`${LIST} is not a mapping`];
  for (const key of ["workflow", "base_push_workflow", "collector", "saved_results"])
    if (typeof list[key] !== "string") return [`${LIST} names no ${key}`];
  const workflowPath = String(list.workflow);
  const collector = String(list.collector);
  const pattern = glob(String(list.saved_results));
  const measured = isRecord(list.measured) ? list.measured : {};
  const notMeasured = isRecord(list.not_measured) ? list.not_measured : {};
  const targets = measuringTargets(model);

  // Every budgets file and budget is listed once, measured or with its reason.
  for (const [file, document] of Object.entries(model.budgetsFiles)) {
    const excluded = Object.entries(notMeasured).find(([prefix]) => file.startsWith(prefix));
    if (excluded) {
      if (typeof excluded[1] !== "string" || !excluded[1].trim())
        problems.push(`${file}: ${excluded[0]} gives no reason CI does not measure it`);
      if (file in measured) problems.push(`${file} is listed both measured and not measured`);
      continue;
    }
    const entries = measured[file];
    if (!isRecord(entries)) {
      problems.push(`${file} is missing from ${LIST}`);
      continue;
    }
    for (const { id } of budgetsOf(document))
      if (!(id in entries)) problems.push(`${file}: budget ${id} is missing from ${LIST}`);
  }
  for (const [file, entries] of Object.entries(measured)) {
    if (!(file in model.budgetsFiles)) {
      problems.push(`${LIST} lists ${file}, which is no budgets file here`);
      continue;
    }
    const ids = budgetsOf(model.budgetsFiles[file]).map((b) => b.id);
    for (const id of Object.keys(isRecord(entries) ? entries : {}))
      if (!ids.includes(id))
        problems.push(`${LIST} lists ${file}: ${id}, which that file does not hold`);
  }

  // Every command that measures saves its report; a cached target names it in its outputs.
  const defaults = isRecord(model.nx.targetDefaults) ? model.nx.targetDefaults : {};
  for (const [key, { check, target, name }] of targets) {
    if (!check.report?.startsWith(REPORTS)) {
      problems.push(`${key} does not save its report under ${REPORTS} with --save-results`);
      continue;
    }
    const fallback = isRecord(defaults[name]) ? defaults[name].cache : undefined;
    const outputs = Array.isArray(target.outputs) ? target.outputs : [];
    if (
      (target.cache ?? fallback ?? false) === true &&
      !outputs.includes(`{workspaceRoot}/${check.report}`)
    )
      problems.push(`${key} is cached but its outputs do not name ${check.report}`);
  }
  for (const line of model.justfile.split("\n")) {
    const check = parseCheck(line);
    if (check && !check.report?.startsWith(REPORTS))
      problems.push(`justfile: "${line.trim()}" does not save its report with --save-results`);
  }

  // Each listed budget: one system, measured by its target, saved as its report, in its job.
  /** @type {Map<string, string>} */
  const listedTarget = new Map();
  for (const [file, entries] of Object.entries(measured))
    for (const [id, raw] of Object.entries(isRecord(entries) ? entries : {})) {
      const entry = /** @type {Entry} */ (isRecord(raw) ? raw : {});
      const where = `${file}: ${id}`;
      if (Array.isArray(entry.system))
        problems.push(`${where} names ${entry.system.length} systems; name its one system`);
      else if (typeof entry.system !== "string" || !entry.system)
        problems.push(`${where} names no system; name its one system`);
      for (const key of ["target", "report", "job", "upload"])
        if (typeof entry[/** @type {keyof Entry} */ (key)] !== "string")
          problems.push(`${where} names no ${key}`);
      const measuredBy = targets.get(String(entry.target));
      if (!measuredBy) {
        problems.push(`${where}: ${entry.target} is no Nx target that runs a check`);
        continue;
      }
      if (!selected(model, measuredBy.check).some((b) => b.file === file && b.id === id))
        problems.push(`${where}: ${entry.target}'s check does not select it`);
      if (measuredBy.check.report !== entry.report)
        problems.push(
          `${where}: ${entry.target} saves ${measuredBy.check.report}, not ${entry.report}`,
        );
      if (typeof entry.upload === "string" && !pattern.test(entry.upload))
        problems.push(
          `${where}: ${entry.upload} is not read by ${collector} (${list.saved_results})`,
        );
      listedTarget.set(`${file}\0${id}`, String(entry.target));
    }
  for (const [key, { check }] of targets)
    for (const b of selected(model, check)) {
      const listed = listedTarget.get(`${b.file}\0${b.id}`);
      if (listed && listed !== key)
        problems.push(`${b.file}: ${b.id} is measured by ${key} too; one upload per budget`);
    }

  const workflow = model.workflows[workflowPath];
  if (!workflow) return [...problems, `${workflowPath} is no workflow here`];
  const jobs = workflow.document.jobs;

  // Every job that measures uploads its reports whatever its check said, on one system each.
  /** @type {Map<string, ReturnType<typeof measuring>>} */
  const measuringJobs = new Map();
  for (const [path, other] of Object.entries(model.workflows))
    for (const [id, job] of Object.entries(other.document.jobs)) {
      const found = measuring(model, job, new Set(targets.keys()));
      if (found.last < 0) continue;
      if (path !== workflowPath)
        problems.push(`${path}: ${id} measures budgets outside ${workflowPath}`);
      else measuringJobs.set(id, found);
    }
  const pr = {
    event_name: "pull_request",
    event: { pull_request: { number: 1 } },
    workflow: workflow.document.name,
  };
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
          problems.push(
            `${id}'s upload is skipped after a ${result === "failure" ? "failure" : "success"}; give it if: always()`,
          );
      const runner = render(job["runs-on"], context);
      const name = String(render(upload.with?.name, context));
      const system = systemOf(String(Array.isArray(runner) ? runner[0] : runner));
      if (!pattern.test(name)) continue;
      systems.add(system);
      // Every budget this lane measures is read from here, so each must be listed here.
      for (const key of found.reached) {
        const check = targets.get(key)?.check;
        for (const b of check ? selected(model, check) : []) {
          const files = /** @type {Record<string, unknown>} */ (measured[b.file] ?? {});
          const entry = /** @type {Entry} */ (isRecord(files[b.id]) ? files[b.id] : {});
          if (entry.job !== id || entry.system !== system)
            problems.push(
              `${collector} would read ${b.file}: ${b.id} from ${id} on ${system}, not from ${entry.job} on its system ${entry.system}`,
            );
        }
      }
    }
    if (systems.size > 1)
      problems.push(`${id} uploads where ${collector} reads from ${[...systems].join(" and ")}`);
  }
  for (const [file, entries] of Object.entries(measured))
    for (const [id, raw] of Object.entries(isRecord(entries) ? entries : {})) {
      const entry = /** @type {Entry} */ (isRecord(raw) ? raw : {});
      const job = measuringJobs.get(String(entry.job));
      if (!job)
        problems.push(
          `${file}: ${id}: ${entry.job} is no job in ${workflowPath} that measures budgets`,
        );
      else if (!job.reached.has(String(entry.target)))
        problems.push(`${file}: ${id}: ${entry.job} never runs ${entry.target}`);
      else {
        const measurer = jobs[String(entry.job)];
        const upload = uploadStep(measurer, job.last);
        const names = expand(measurer.strategy?.matrix, { github: pr }).map((matrix) =>
          String(render(upload?.with?.name, { github: pr, matrix })),
        );
        if (!names.includes(String(entry.upload)))
          problems.push(`${file}: ${id}: ${entry.job} uploads no ${entry.upload}`);
      }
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
    const needs = typeof job.needs === "string" ? [job.needs] : (job.needs ?? []);
    for (const id of measuringJobs.keys())
      if (!needs.includes(id))
        problems.push(`${collector} does not wait for ${id}, which measures`);
    const combos = needs.reduce(
      (/** @type {Record<string, {result: string}>[]} */ acc, need) =>
        acc.flatMap((row) => RESULTS.map((result) => ({ ...row, [need]: { result } }))),
      [{}],
    );
    for (const outcome of combos)
      if (!holds(job.if, { github: pr, needs: outcome })) {
        problems.push(`${collector} is skipped on a pull request when ${JSON.stringify(outcome)}`);
        break;
      }
    // Every plan of a pull request, its Mac proof run or skipped, collects after what measured.
    for (const policy of [
      { macosRequired: true, isReleaseOnly: false },
      { macosRequired: false, isReleaseOnly: true },
    ])
      for (const failed of [
        {},
        Object.fromEntries([...measuringJobs.keys()].map((id) => [id, { result: "failure" }])),
      ]) {
        const plan = planCollection(workflow, collector, policy, failed);
        if (!plan.collected)
          problems.push(`${collector} does not run when ${JSON.stringify({ policy, failed })}`);
        for (const id of plan.ran)
          if (measuringJobs.has(id) && !plan.after.includes(id))
            problems.push(
              `${collector} may run before ${id} when macosRequired is ${policy.macosRequired}`,
            );
      }
  }
  for (const [path, other] of Object.entries(model.workflows))
    for (const [id, waiting] of Object.entries(other.document.jobs)) {
      const needs = typeof waiting.needs === "string" ? [waiting.needs] : (waiting.needs ?? []);
      if (needs.includes(collector)) problems.push(`${path}: ${id} waits for ${collector}`);
    }

  // On each push to main the collector runs alone, in a run no later push cancels or replaces.
  const push = { event_name: "push", ref: "refs/heads/main" };
  for (const [path, other] of Object.entries(model.workflows)) {
    const found = other.document.jobs[collector];
    if (!found || !triggered(other.document, push)) continue;
    if (
      !holds(found.if, {
        github: { event_name: "push", ref: "refs/heads/main", event: {} },
        needs: {},
      })
    )
      continue;
    for (const [level, concurrency] of [
      ["workflow", other.document.concurrency],
      ["job", found.concurrency],
    ]) {
      const groups = pushGroups(
        /** @type {import("./contracts.js").Concurrency | undefined} */ (concurrency),
        String(other.document.name),
      );
      const cancels =
        typeof concurrency === "object" && String(concurrency["cancel-in-progress"]) !== "false";
      if (!groups || groups[0] === groups[1] || cancels)
        problems.push(
          `${path}: two pushes to main share or cancel one ${level} concurrency group; group by github.sha`,
        );
    }
  }
  const basePath = String(list.base_push_workflow);
  const base = model.workflows[basePath];
  if (!base || !triggered(base.document, push))
    problems.push(`${basePath} does not run on pushes to main`);
  else {
    const found = base.document.jobs[collector];
    collects(found, basePath);
    if (found?.needs?.length)
      problems.push(`${basePath}: ${collector} waits for other jobs; it runs alone`);
    if (
      found &&
      !holds(found.if, {
        github: { event_name: "push", ref: "refs/heads/main", event: {} },
        needs: {},
      })
    )
      problems.push(`${basePath}: ${collector} is skipped on a push to main`);
  }
  return problems;
}

/**
 * Plans a pull request's run: whether the collector runs, and the jobs it runs after.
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
    const needs = jobs[id]?.needs;
    for (const need of typeof needs === "string" ? [needs] : (needs ?? []))
      if (!after.has(need)) {
        after.add(need);
        walk(need);
      }
  };
  walk(collector);
  return {
    collected: run.results[collector]?.result !== "skipped" && collector in run.results,
    ran: Object.entries(run.results)
      .filter(([, outcome]) => outcome.result !== "skipped")
      .map(([id]) => id),
    after: [...after],
  };
}
