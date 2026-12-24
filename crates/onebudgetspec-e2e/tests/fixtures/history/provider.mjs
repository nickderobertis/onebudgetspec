// A provider standing in for a CI host and its version control, as the history journeys
// drive it: it answers the provider protocol from the state directory its argument names,
// which the journey writes, and appends to `requests.jsonl` there every request it receives,
// with its `op`, and a line on holding or answering one, without.
//
//   workspace.json                the answer to `workspace`
//   artifacts/<artifact>.json     the entries, newest key first: {key, ref, head_sha,
//                                 created_at, expires_at?, expired?}
//   files/<key>/<name>            each entry's saved files; an entry with none has expired
//   commits.json                  the base branch's commits, newest first
//   holds.json                    [{op, until}]: the first request of `op` waits until the
//                                 file `until` exists, so another program can be seen
//                                 waiting before it is answered
//   fails.json                    [{op, key?}]: the first request of `op` (of entry `key`)
//                                 fails
//   cuts.json                     [{artifact, count}]: the first listing of `artifact`
//                                 answers only its first `count` entries, as incomplete
//   shallow.json                  how many of the newest commits a checkout lists, where it
//                                 does not hold them all
//   repositories.json             {repository: directory}: a repository named here has its
//                                 artifacts, files and commits answered from that state
//                                 directory instead, found from this one when relative,
//                                 its requests still logged here
//
// Asked for the `newest` entries, it answers at most that many, reading its listing in pages
// of 100 as a host does and logging each page it read as {page, artifact}; `complete` then says
// whether they are every one. A listing of every entry past the one asked after reads as many
// pages as hold it.
//
// A listing's revision is its newest key and length; handed back unchanged, the listing is
// answered `unchanged` at no charge, as a host's conditional request is.

import {
  appendFileSync,
  closeSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
} from "node:fs";
import { join, resolve } from "node:path";

const state = process.argv[2];
const read = (name, fallback) =>
  existsSync(join(state, name)) ? JSON.parse(readFileSync(join(state, name), "utf8")) : fallback;
const request = JSON.parse(readFileSync(0, "utf8"));
const log = (entry) => appendFileSync(join(state, "requests.jsonl"), `${JSON.stringify(entry)}\n`);

log({ ...request, pid: process.pid, at: Date.now() });

// The state directory this request's repository is answered from.
const served = resolve(state, read("repositories.json", {})[request.repository] ?? ".");
const readServed = (name, fallback) =>
  existsSync(join(served, name)) ? JSON.parse(readFileSync(join(served, name), "utf8")) : fallback;

// The first request of an op that a rule names, once across every process: the rule's
// marker file is created exclusively.
function first(rules, kind) {
  mkdirSync(join(state, "taken"), { recursive: true });
  return rules.findIndex((rule, index) => {
    if (rule.op !== request.op || (rule.key && rule.key !== request.key)) return false;
    try {
      closeSync(openSync(join(state, "taken", `${kind}-${index}`), "wx"));
      return true;
    } catch {
      return false;
    }
  });
}

const hold = first(read("holds.json", []), "hold");
if (hold >= 0) {
  const until = join(state, read("holds.json", [])[hold].until);
  log({ held: request.op, pid: process.pid, at: Date.now() });
  const deadline = Date.now() + 120_000;
  while (!existsSync(until)) {
    if (Date.now() > deadline) {
      process.stderr.write(`held ${request.op} past two minutes\n`);
      process.exit(1);
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
  }
}
if (first(read("fails.json", []), "fail") >= 0) {
  process.stderr.write(`the host refused ${request.op}\n`);
  process.exit(1);
}

const answer = (body) => {
  log({ answered: request.op, pid: process.pid, at: Date.now() });
  process.stdout.write(JSON.stringify(body));
};

switch (request.op) {
  case "workspace":
    answer(read("workspace.json"));
    break;
  case "entries": {
    const all = readServed(join("artifacts", `${request.artifact}.json`), []);
    const revision = `${all[0]?.key ?? "none"}:${all.length}`;
    if (request.revision === revision) {
      answer({
        entries: [],
        complete: true,
        revision,
        unchanged: true,
        cost: { requests: 1, charged: 0 },
      });
      break;
    }
    const stop = all.findIndex((entry) => entry.key === request.after);
    const newer = stop >= 0 ? all.slice(0, stop) : all;
    const entries = newer.slice(0, request.newest ?? newer.length);
    const pages = Math.max(1, Math.ceil(entries.length / 100));
    for (let page = 1; page <= pages; page += 1) log({ page, artifact: request.artifact });
    const cuts = read("cuts.json", []);
    const cut = first(
      cuts.map((rule) => ({ op: rule.artifact === request.artifact ? "entries" : "" })),
      "cut",
    );
    answer({
      entries: cut >= 0 ? entries.slice(0, cuts[cut].count) : entries,
      complete: cut < 0 && entries.length === newer.length,
      revision: cut >= 0 ? undefined : revision,
      unchanged: false,
      cost: { requests: pages, charged: pages },
    });
    break;
  }
  case "entry": {
    const listed = existsSync(join(served, "files", request.key))
      ? readdirSync(join(served, "files", request.key))
      : null;
    if (listed === null) {
      process.stderr.write(`entry ${request.key} has expired\n`);
      process.exit(1);
    }
    mkdirSync(request.output, { recursive: true });
    for (const name of listed)
      copyFileSync(join(served, "files", request.key, name), join(request.output, name));
    answer({ files: listed, cost: { requests: 1, charged: 1 } });
    break;
  }
  case "commits": {
    const branch = readServed("commits.json", []);
    const all = branch.slice(0, readServed("shallow.json", branch.length));
    const stop = all.findIndex((commit) => commit.sha === request.after);
    answer({
      commits: stop >= 0 ? all.slice(0, stop) : all,
      complete: stop >= 0 || all.length === branch.length,
      cost: { requests: 1, charged: 1 },
    });
    break;
  }
  default:
    process.stderr.write(`unknown op ${request.op}\n`);
    process.exit(1);
}
