/**
 * Builds what the server embeds from web/, into ../src/static/. The built
 * files are committed, so cargo and Docker never need Bun; CI rebuilds
 * them and fails if they differ.
 *
 * 1. ainki-core as WebAssembly (`bun build.ts wasm` does only this): cargo
 *    with the pinned toolchain and every local path remapped, so the bytes
 *    are the same on every machine, then wasm-bindgen. Its JavaScript glue
 *    and types land in src/editor/gen/ (generated, not committed); the
 *    module is ../src/static/core.wasm.
 * 2. The page scripts, src/*.ts: tsc strips the types (nothing is bundled
 *    or minified, comments stay) and each result lands as it is.
 * 3. The doc editor, src/editor/main.ts: bundled with CodeMirror and the
 *    glue, and minified, into editor.js.
 */
import { readdir, rm, rename } from "node:fs/promises";
import { homedir } from "node:os";
import { resolve } from "node:path";

const OUT = "../src/static";
/** The toolchain CI's lint job pins; the same rustc makes the same bytes. */
const RUST = "1.100.0";
/** Must equal the wasm-bindgen crate version in core-wasm/Cargo.toml. */
const BINDGEN = "0.2.130";
const GEN = "src/editor/gen";

function run(cmd: string[], env: Record<string, string> = {}): void {
  const p = Bun.spawnSync(cmd, { stdout: "inherit", stderr: "inherit", env: { ...process.env, ...env } });
  if (p.exitCode !== 0) {
    console.error(`${cmd.join(" ")} failed: nothing more was built.`);
    process.exit(1);
  }
}

function wasm(): void {
  const version = Bun.spawnSync(["wasm-bindgen", "--version"]).stdout.toString().trim();
  if (version !== `wasm-bindgen ${BINDGEN}`) {
    console.error(`Needs wasm-bindgen ${BINDGEN} (found "${version || "none"}"): cargo install wasm-bindgen-cli --version ${BINDGEN} --locked`);
    process.exit(1);
  }
  const repo = resolve("..");
  const cargoHome = process.env["CARGO_HOME"] ?? `${homedir()}/.cargo`;
  const target = `${repo}/target/web`;
  run(
    ["cargo", `+${RUST}`, "build", "--locked", "-p", "ainki-core-wasm", "--target", "wasm32-unknown-unknown", "--profile", "wasm"],
    {
      CARGO_TARGET_DIR: target,
      RUSTFLAGS: `--remap-path-prefix=${repo}=/ainki --remap-path-prefix=${cargoHome}=/cargo`,
    },
  );
  run([
    "wasm-bindgen", "--target", "web", "--remove-name-section", "--remove-producers-section",
    "--out-dir", GEN, "--out-name", "core",
    `${target}/wasm32-unknown-unknown/wasm/ainki_core_wasm.wasm`,
  ]);
}

wasm();
await rename(`${GEN}/core_bg.wasm`, `${OUT}/core.wasm`);
console.log(`${OUT}/core.wasm`);
if (process.argv[2] === "wasm") process.exit(0);

await rm("dist", { recursive: true, force: true });
run(["bun", "--bun", "tsc", "-p", ".", "--noEmit", "false"]);
for (const entry of await readdir("dist", { withFileTypes: true })) {
  if (!entry.isFile()) continue;
  const file = entry.name;
  const source = file.replace(/\.js$/, ".ts");
  const banner = `// Built from web/src/${source} by \`bun run build\` in web/. Edit that file, not this one.\n`;
  await Bun.write(`${OUT}/${file}`, banner + (await Bun.file(`dist/${file}`).text()));
  console.log(`${OUT}/${file}`);
}

const editor = await Bun.build({
  entrypoints: ["src/editor/main.ts"],
  target: "browser",
  format: "esm",
  minify: true,
});
if (!editor.success || editor.outputs.length !== 1) {
  for (const log of editor.logs) console.error(log);
  console.error("Bundling the editor failed.");
  process.exit(1);
}
const [bundle] = editor.outputs;
if (bundle === undefined) process.exit(1);
const banner = "// Built from web/src/editor/ (with CodeMirror, MIT) by `bun run build` in web/. Edit those files, not this one.\n";
await Bun.write(`${OUT}/editor.js`, banner + (await bundle.text()));
console.log(`${OUT}/editor.js`);
