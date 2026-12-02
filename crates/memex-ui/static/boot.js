// Entry point of the web UI: starts the WebAssembly app. The editor bundle
// is only fetched when a note is first opened in edit mode.
// (`cargo xtask ui` appends a content hash to these references.)
import init from "./memex_ui.js";

window.__memexLoadEditor = () => import("./editor.js");

init({ module_or_path: new URL("./memex_ui_bg.wasm", import.meta.url) }).catch((e) => {
  console.error(e);
  const el = document.getElementById("boot");
  if (el) el.textContent = "Memex could not start: " + e;
});
