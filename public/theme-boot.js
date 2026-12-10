// Runs before first paint: applies the stored theme so the splash (and the
// window behind it) never flashes the wrong colour. Kept in sync with src/lib/theme.ts.
(function () {
  try {
    var s = localStorage.getItem("loors_theme");
    var light = s === "light" || (s === "system" && matchMedia("(prefers-color-scheme: light)").matches);
    document.documentElement.dataset.theme = light ? "light" : "dark";
  } catch (e) {
    document.documentElement.dataset.theme = "dark";
  }
})();
