// A cache program that knows only `get` and `put`, keeping values in the directory its
// argument names. Asked for anything else, such as a claim, it fails, as a cache written
// without claims would.

import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";

// Windows refuses for a moment to replace a file another process is reading; try again.
const replace = (from, to) => {
  for (let tries = 1; ; tries += 1) {
    try {
      return renameSync(from, to);
    } catch (error) {
      if (tries === 100 || !["EPERM", "EACCES", "EBUSY"].includes(error.code)) throw error;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
    }
  }
};

const root = process.argv[2];
const request = JSON.parse(readFileSync(0, "utf8"));
mkdirSync(root, { recursive: true });
const path = join(root, createHash("sha256").update(request.key).digest("hex"));

if (request.op === "get") {
  process.stdout.write(
    JSON.stringify(existsSync(path) ? { value: readFileSync(path, "utf8") } : {}),
  );
} else if (request.op === "put") {
  writeFileSync(`${path}.${process.pid}`, request.value);
  replace(`${path}.${process.pid}`, path);
  process.stdout.write("{}");
} else {
  process.stderr.write(`plain-cache: no ${request.op}\n`);
  process.exit(1);
}
