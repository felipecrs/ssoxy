// Publishes the JSON Schemas the binary's tests generate (schema/) at the URLs the config and the
// catalog files name in `$schema` (ADR 0039): https://ssoxy.felipecrs.com/schema/v0/<name>.json.
// `v0` changes only when 1.0 breaks a file. Runs before `astro dev` and `astro build`.
import { copyFileSync, mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";

const from = (file) => fileURLToPath(new URL(`../../schema/${file}`, import.meta.url));
const dir = fileURLToPath(new URL("../public/schema/v0/", import.meta.url));

mkdirSync(dir, { recursive: true });
copyFileSync(from("config.schema.json"), `${dir}config.json`);
copyFileSync(from("catalog-entry.schema.json"), `${dir}catalog-entry.json`);
