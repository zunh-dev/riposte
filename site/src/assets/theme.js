(function () {
  var KEY = "riposte.theme";
  var root = document.documentElement;

  function readStored() {
    try {
      var val = window.localStorage.getItem(KEY);
      return val === "dark" || val === "light" ? val : "system";
    } catch (_) {
      return "system";
    }
  }

  function applyTheme(choice) {
    if (choice === "dark" || choice === "light") {
      root.setAttribute("data-theme", choice);
    } else {
      root.removeAttribute("data-theme");
    }
    var effective = choice;
    if (choice !== "dark" && choice !== "light") {
      effective =
        window.matchMedia &&
        window.matchMedia("(prefers-color-scheme: dark)").matches
          ? "dark"
          : "light";
    }
    root.setAttribute("data-resolved-theme", effective);
    var metas = document.querySelectorAll('meta[name="theme-color"]');
    var color = effective === "dark" ? "#0D1117" : "#FFFFFF";
    for (var i = 0; i < metas.length; i++) {
      if (choice === "dark" || choice === "light") {
        metas[i].setAttribute("content", color);
      } else {
        var m = metas[i].getAttribute("media") || "";
        metas[i].setAttribute("content", m.indexOf("dark") !== -1 ? "#0D1117" : "#FFFFFF");
      }
    }
    return effective;
  }

  var initial = readStored();
  applyTheme(initial);

  window.__riposteTheme = {
    key: KEY,
    choice: initial,
    apply: applyTheme,
    read: readStored
  };
})();
