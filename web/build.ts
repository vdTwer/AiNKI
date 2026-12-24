/**
 * Builds the page scripts: tsc strips the types from src/*.ts (nothing is
 * bundled or minified, comments stay) and each result lands in
 * ../src/static/, where the server embeds it. The built files are
 * committed, so cargo and Docker never need Bun; CI rebuilds them and
 * fails if they differ.
 */
import { readdir, rm } from "node:fs/promises";

const OUT = "../src/static";

await rm("dist", { recursive: true, force: true });
const tsc = Bun.spawnSync(["bun", "--bun", "tsc", "-p", ".", "--noEmit", "false"], { stdout: "inherit", stderr: "inherit" });
if (tsc.exitCode !== 0) {
  console.error("tsc failed: nothing was built.");
  process.exit(1);
}
for (const file of await readdir("dist")) {
  const source = file.replace(/\.js$/, ".ts");
  const banner = `// Built from web/src/${source} by \`bun run build\` in web/. Edit that file, not this one.\n`;
  await Bun.write(`${OUT}/${file}`, banner + (await Bun.file(`dist/${file}`).text()));
  console.log(`${OUT}/${file}`);
}
