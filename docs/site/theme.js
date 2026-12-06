// Sets the theme before the first paint so dark-theme readers see no white flash. Loaded as a
// blocking script in the head. Same rule as the app (ui/public/theme.js); site.js owns the toggle.
(function () {
  var choice = null;
  try {
    choice = window.localStorage.getItem('sourcelens.theme');
  } catch (e) {
    // Storage unavailable: follow the system theme.
  }
  if (choice !== 'light' && choice !== 'dark') {
    choice = window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
  }
  document.documentElement.dataset.theme = choice;
})();
