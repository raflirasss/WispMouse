// Runs before the first paint, so the window never flashes in another theme. sound.ts keeps the look from then on.
(function () {
  var ui = {};
  try { ui = JSON.parse(localStorage.getItem("spirit-ui") || "{}"); } catch (e) {}
  var moved = ui.look >= 1; // older settings move to the new look once (sound.ts)
  var mode = moved ? ui.mode : "system";
  var light = mode === "light" || (mode !== "dark" && matchMedia("(prefers-color-scheme: light)").matches);
  document.documentElement.dataset.theme = (moved && ui.theme) || "wispmouse";
  document.documentElement.dataset.mode = light ? "light" : "dark";
})();
