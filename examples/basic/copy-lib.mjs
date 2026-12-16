// Copies moqqy-meet's browser files (src/ and vendor/) into public/lib/,
// so the page imports the library with no bundler. wrangler runs this
// before `dev` and `deploy` (the "build" setting in wrangler.jsonc).
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { cp, rm } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const lib = join(here, "public", "lib");

await rm(lib, { recursive: true, force: true });
// The server code stays out: the page only needs the client.
await cp(join(root, "src"), join(lib, "src"), { recursive: true, filter: (p) => !p.includes(`${join("src", "server")}`) });
await cp(join(root, "vendor"), join(lib, "vendor"), { recursive: true });
console.log("Copied moqqy-meet into public/lib/");
