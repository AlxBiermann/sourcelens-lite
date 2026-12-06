// Page behaviour shared by the landing page and the docs: the theme toggle, the mark that follows
// the reader in the rail and in "On this page", copy buttons on code, and the folded page list of
// the docs on narrow screens. Every page works without this script; it only adds to it.

const STORAGE_KEY = 'sourcelens.theme';
const LABEL = { system: 'System theme', light: 'Light theme', dark: 'Dark theme' };
const NEXT = { system: 'light', light: 'dark', dark: 'system' };
const systemDark = window.matchMedia('(prefers-color-scheme: dark)');

function themeChoice() {
  try {
    const stored = window.localStorage.getItem(STORAGE_KEY);
    if (stored === 'light' || stored === 'dark') return stored;
  } catch {
    // Storage can be unavailable (private mode); fall back to the system theme.
  }
  return 'system';
}

function applyTheme(choice) {
  const resolved = choice === 'system' ? (systemDark.matches ? 'dark' : 'light') : choice;
  document.documentElement.dataset.theme = resolved;
}

function startThemeToggle(button) {
  const label = button.querySelector('[data-theme-label]');
  const show = (choice) => {
    button.dataset.choice = choice;
    label.textContent = LABEL[choice];
  };
  button.addEventListener('click', () => {
    const choice = NEXT[themeChoice()];
    try {
      if (choice === 'system') window.localStorage.removeItem(STORAGE_KEY);
      else window.localStorage.setItem(STORAGE_KEY, choice);
    } catch {
      // Not persisted; the choice still applies to this page.
    }
    applyTheme(choice);
    show(choice);
  });
  systemDark.addEventListener('change', () => {
    if (themeChoice() === 'system') applyTheme('system');
  });
  show(themeChoice());
  button.hidden = false;
}

/**
 * Marks the link of the section the reader is in with aria-current: the last one whose top has
 * passed the upper third of the window. `links`: id → anchor, in page order.
 */
function followReader(links) {
  const sections = [...links.keys()].map((id) => document.getElementById(id)).filter(Boolean);
  if (sections.length === 0) return;
  let queued = false;
  const update = () => {
    queued = false;
    const line = window.innerHeight * 0.35;
    let current = sections[0];
    for (const section of sections) {
      if (section.getBoundingClientRect().top <= line) current = section;
    }
    // A short last section never reaches the line; the end of the page belongs to it.
    const root = document.documentElement;
    if (window.innerHeight + window.scrollY >= root.scrollHeight - 2) current = sections[sections.length - 1];
    for (const [id, a] of links) {
      if (id === current.id) a.setAttribute('aria-current', 'location');
      else a.removeAttribute('aria-current');
    }
  };
  const queue = () => {
    if (queued) return;
    queued = true;
    window.requestAnimationFrame(update);
  };
  window.addEventListener('scroll', queue, { passive: true });
  window.addEventListener('resize', queue);
  update();
}

function startSpy(nav) {
  const links = new Map();
  for (const a of nav.querySelectorAll("a[href^='#']")) links.set(a.getAttribute('href').slice(1), a);
  followReader(links);
}

/** Fills "On this page" from the page's h2 headings. Stays hidden on a page with fewer than two. */
function startToc(toc) {
  const headings = [...document.querySelectorAll('.doc__body h2[id]')];
  if (headings.length < 2) return;
  const list = toc.querySelector('ol');
  const links = new Map();
  for (const heading of headings) {
    const a = document.createElement('a');
    a.className = 'toc__link';
    a.href = `#${heading.id}`;
    a.textContent = heading.textContent;
    const li = document.createElement('li');
    li.append(a);
    list.append(li);
    links.set(heading.id, a);
  }
  toc.hidden = false;
  followReader(links);
}

function startCopy(figure) {
  const pre = figure.querySelector('pre');
  if (!pre || !navigator.clipboard) return;
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'copy';
  button.textContent = 'Copy';
  let reset = 0;
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(pre.textContent.replace(/\n$/, ''));
      button.textContent = 'Copied';
    } catch {
      button.textContent = 'Copy failed. Select the text instead.';
    }
    window.clearTimeout(reset);
    reset = window.setTimeout(() => {
      button.textContent = 'Copy';
    }, 2000);
  });
  if (figure.querySelector('.code__label')) figure.classList.add('code--labelled');
  figure.append(button);
}

// The docs page list is a disclosure under the top bar on narrow screens and always open in the rail.
function startPages(pages) {
  const wide = window.matchMedia('(min-width: 900px)');
  const sync = () => {
    pages.open = wide.matches;
  };
  wide.addEventListener('change', sync);
  sync();
}

const toggle = document.querySelector('[data-theme-toggle]');
if (toggle) startThemeToggle(toggle);
const spy = document.querySelector('[data-spy]');
if (spy) startSpy(spy);
const toc = document.querySelector('[data-toc]');
if (toc) startToc(toc);
const pages = document.querySelector('[data-pages]');
if (pages) startPages(pages);
for (const figure of document.querySelectorAll('.code:not([data-output])')) startCopy(figure);
// A block of code that scrolls sideways must be reachable with the keyboard.
for (const pre of document.querySelectorAll('.code__pre, .ascii')) {
  if (pre.scrollWidth > pre.clientWidth) pre.tabIndex = 0;
}
