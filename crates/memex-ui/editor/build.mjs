// Bundles the editor into one self-contained ES module: ../static/editor.js
import { build } from "esbuild";

await build({
  entryPoints: ["src/editor.js"],
  outfile: "../static/editor.js",
  bundle: true,
  format: "esm",
  minify: true,
  target: ["es2020"],
  legalComments: "none",
});
console.log("built ../static/editor.js");
