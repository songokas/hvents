// Builds ../index.html: the page with its styles, scripts and libraries in one
// file, so it loads nothing from the network

import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { build } from "esbuild";

const here = fileURLToPath(new URL(".", import.meta.url));
const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const LIBRARIES = ["yaml", "@dagrejs/dagre", "@dagrejs/graphlib"];

const bundle = await build({
  absWorkingDir: here,
  entryPoints: ["app.js"],
  bundle: true,
  format: "iife",
  minify: true,
  charset: "utf8",
  legalComments: "inline",
  write: false,
});

const licenses = LIBRARIES.map((name) => `${name}\n\n${read(`node_modules/${name}/LICENSE`).trim()}`)
  .join("\n\n");
const script = `/*\n${licenses}\n*/\n${bundle.outputFiles[0].text}`.replaceAll("</script", "<\\/script");

const page = read("page.html")
  .replace("/*__STYLE__*/", () => read("style.css").trim())
  .replace("/*__SCRIPT__*/", () => script.trim());

const output = new URL("../index.html", import.meta.url);
if (process.argv.includes("--check")) {
  if (readFileSync(output, "utf8") !== page) {
    console.error("index.html is not up to date, run npm run build in web/");
    process.exit(1);
  }
} else {
  writeFileSync(output, page);
}
