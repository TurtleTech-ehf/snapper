// Before the first paint. The switches in the header store the choice.
(function () {
  var root = document.documentElement;
  try {
    var theme = localStorage.getItem("snapper-theme");
    if (theme === "dark" || theme === "light") root.dataset.theme = theme;
  } catch {}
  var known = ["en", "is", "pl"];
  var lang = "";
  try {
    var saved = localStorage.getItem("snapper-lang");
    if (known.includes(saved)) lang = saved;
  } catch {}
  if (!lang) {
    var nav = (navigator.language || "").toLowerCase();
    lang = known.find(function (code) { return nav.startsWith(code); }) || "en";
  }
  root.dataset.lang = lang;
})();
