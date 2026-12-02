// Applies the stored theme before the first paint (no flash). Kept as a
// tiny separate file because the CSP forbids inline scripts.
(function () {
  try {
    var t = localStorage.getItem("memex.theme");
    // Dark is the default; light only when the user chose it.
    if (t !== "light") t = "dark";
    document.documentElement.setAttribute("data-theme", t);
    var l = localStorage.getItem("memex.lang");
    if (l) document.documentElement.setAttribute("lang", l);
  } catch (e) {}
})();
