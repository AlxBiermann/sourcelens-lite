// The hero. A wall of source text stands for repositories that are not on the reader's machine;
// the black block beside the headline is the agent's side of one MCP call. Three calls repeat:
// the argument is typed, a front sweeps the wall and marks every match in yellow, the lines the
// answer cites turn from grey to ink, the lens (a disc of ink with the text reversed inside)
// moves onto them, and the answer arrives in the block. The calls, line numbers and answers are
// what a dev-mode instance returns for its demo repositories. One authored loop, drawn as a
// function of the loop time, so pause, reduced motion and resizing show the same frame for the
// same time. While the pointer is over the wall, the lens follows it.
import { COLUMNS } from './wall-data.js';

const QUERIES = [
  {
    tool: 'search_code',
    key: 'query',
    value: 'retry backoff',
    marks: /retry|backoff/gi,
    hits: [['src/api/client.ts', 25, 37]],
    focus: ['src/api/client.ts', 30],
    answer: [
      '2 results for "retry backoff" (lexical)',
      '',
      '1. acme/web src/api/client.ts:25-37  function retryWithBackoff',
      ['```typescript'],
      ['/** Runs `request` up to `attempts` times, doubling the pause after each failure. */'],
      ['export async function retryWithBackoff<T>(request: () => Promise<T>, attempts = 3, pauseMs = 200): Promise<T> {'],
      ['  let lastError: unknown;'],
      ['  for (let attempt = 0; attempt < attempts; attempt++) {'],
      ['    try {'],
      ['      return await request();'],
      ['    } catch (error) {'],
      ['      lastError = error;'],
      ['      await new Promise((resolve) => setTimeout(resolve, pauseMs * 2 ** attempt));'],
      ['    }'],
      ['  }'],
    ],
  },
  {
    tool: 'find_symbol',
    key: 'name',
    value: 'Invoice',
    marks: /\bInvoice\b/g,
    hits: [
      ['src/billing/invoice.rs', 28, 34],
      ['src/billing/invoice.rs', 36, 49],
    ],
    focus: ['src/billing/invoice.rs', 33],
    answer: [
      '1. struct Invoice — acme/api src/billing/invoice.rs:28-34',
      ['   pub struct Invoice'],
      '2. impl Invoice — acme/api src/billing/invoice.rs:36-49',
      ['   impl Invoice'],
      '3. type Invoice — acme/web src/api/client.ts:1-6',
      ['   type Invoice = {'],
    ],
  },
  {
    tool: 'grep_code',
    key: 'pattern',
    value: 'customer_id',
    marks: /customer_id/g,
    hits: [
      ['migrations/001_invoices.sql', 9, 9],
      ['migrations/001_invoices.sql', 14, 14],
      ['src/billing/invoice.rs', 30, 30],
      ['src/billing/invoice.rs', 39, 39],
    ],
    focus: ['migrations/001_invoices.sql', 11],
    answer: [
      '4 matching lines in 2 files for "customer_id" (complete, 11 files searched)',
      '',
      'acme/api migrations/001_invoices.sql',
      ['  9:   customer_id INTEGER NOT NULL REFERENCES customers(id),'],
      ['  14: CREATE INDEX invoices_customer ON invoices(customer_id, issued_at DESC);'],
      '',
      'acme/api src/billing/invoice.rs',
      ['  30:     pub customer_id: u64,'],
      ['  39:             customer_id: 42,'],
    ],
  },
];

// One call, in ms from its start.
const QUERY_MS = 6400;
const TYPE_AT = 350;
const TYPE_END = 1250;
const SEND_AT = 1500;
const SWEEP_MS = 800;
const HITS_AT = 1950;
const HIT_STEP = 38;
const ANSWER_AT = 2450;
const ANSWER_STEP = 70;
const LOOP_MS = QUERY_MS * QUERIES.length;
// The frame shown without motion: the first call, answered.
const POSTER_MS = 5200;

// A column: "123  " and the code, cut at a fixed width, like a narrow printout.
const GUTTER = 5;
const CODE_W = 41;
const COL_W = GUTTER + CODE_W;
const PITCH = COL_W + 3;
const PAD_TOP = 14;

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

function escapeHtml(text) {
  return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

/** The lines of an answer as HTML, matches marked. An array entry is a line of code: it never wraps. */
function answerHtml(query) {
  return query.answer
    .map((entry) => {
      const code = Array.isArray(entry);
      const text = code ? entry[0] : entry;
      let html = '';
      let last = 0;
      for (const m of text.matchAll(query.marks)) {
        html += `${escapeHtml(text.slice(last, m.index))}<mark>${escapeHtml(m[0])}</mark>`;
        last = m.index + m[0].length;
      }
      html += escapeHtml(text.slice(last));
      return `<span class="agent__line${code ? ' agent__line--code' : ''}">${html}</span>`;
    })
    .join('');
}

function startHero(hero) {
  const stage = hero.querySelector('[data-stage]');
  const canvas = stage.querySelector('canvas');
  const ctx = canvas.getContext('2d');
  const words = hero.querySelector('[data-words]');
  const button = hero.querySelector('[data-pause]');
  const buttonLabel = button.querySelector('[data-pause-label]');
  const toolEl = hero.querySelector('[data-tool]');
  const keyEl = hero.querySelector('[data-key]');
  const argEl = hero.querySelector('[data-arg]');
  const caretEl = hero.querySelector('[data-caret]');
  const answerEl = hero.querySelector('[data-answer]');
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');

  // Layout, set by measure().
  let dpr = 1;
  let viewW = 0;
  let viewH = 0;
  let size = 13;
  let lh = 18;
  let adv = 7.8;
  let originX = 48;
  let radius = 118;
  let rowCount = 0;
  let layerCols = 0;
  let grid = []; // per column: rows of { kind, text, path, line }
  let pale = null;
  let ink = null;
  let inverse = null;
  let plans = []; // per query: { marks, hitRows, focus, pan }
  let colors = {};

  // Playback.
  let loopT = 0;
  let last = 0;
  let raf = 0;
  let playing = true;
  let visible = true;
  let ready = false;
  let pointer = null;
  let lens = null;
  let pan = 0;
  let lastKey = '';
  let shownQuery = -1;
  let shownTyped = -1;
  let shownLines = -1;
  let lineEls = [];

  const font = (weight) => `${weight} ${size}px "Commit Mono", ui-monospace, "SF Mono", Menlo, monospace`;
  const colX = (col) => col * PITCH * adv;

  function buildGrid() {
    grid = COLUMNS.map((column) => {
      const rows = [];
      while (rows.length < rowCount) {
        for (const segment of column.segments) {
          rows.push({ kind: 'head', text: `${column.repo}  ${segment.path}`.slice(0, COL_W) });
          segment.lines.forEach((code, i) => {
            const line = segment.start + i;
            rows.push({
              kind: 'code',
              text: `${String(line).padStart(3)}  ${code.slice(0, CODE_W)}`,
              path: segment.path,
              line,
            });
          });
          rows.push({ kind: 'blank', text: '' });
        }
      }
      return rows.slice(0, rowCount);
    });
  }

  /** The wall's text in one colour, as far to the right as the window and the pans can reach. */
  function layer(codeColor, headColor) {
    const c = document.createElement('canvas');
    c.width = Math.ceil(layerCols * PITCH * adv * dpr);
    c.height = Math.ceil(rowCount * lh * dpr);
    const x = c.getContext('2d');
    x.scale(dpr, dpr);
    x.textBaseline = 'middle';
    grid.slice(0, layerCols).forEach((rows, col) => {
      rows.forEach((row, r) => {
        if (row.kind === 'blank') return;
        x.font = font(row.kind === 'head' ? 700 : 400);
        x.fillStyle = row.kind === 'head' ? headColor : codeColor;
        x.fillText(row.text, colX(col), r * lh + lh / 2 + 1);
      });
    });
    return c;
  }

  /** The row of a file's line: its first appearance on the wall. */
  function find(path, line) {
    for (let col = 0; col < grid.length; col++) {
      const row = grid[col].findIndex((r) => r.path === path && r.line === line);
      if (row !== -1) return { col, row };
    }
    return null;
  }

  function buildPlans() {
    plans = QUERIES.map((query) => {
      const at = find(...query.focus) ?? { col: 0, row: 4 };
      // Bring the column of the answer into view where the wall is narrower than three columns.
      const right = colX(at.col) + COL_W * adv;
      const queryPan = Math.min(colX(at.col), Math.max(0, right + originX + 12 - viewW));
      const marks = [];
      grid.forEach((rows, col) => {
        rows.forEach((row, r) => {
          if (row.kind !== 'code') return;
          const code = row.text.slice(GUTTER);
          for (const m of code.matchAll(query.marks)) {
            const x = colX(col) + (GUTTER + m.index) * adv;
            const share = clamp((x + originX - queryPan) / viewW, 0, 1);
            marks.push({ x, row: r, text: m[0], at: SEND_AT + share * SWEEP_MS });
          }
        });
      });
      const hitRows = [];
      for (const [path, from, to] of query.hits) {
        for (let line = from; line <= to; line++) {
          const cell = find(path, line);
          if (cell) hitRows.push(cell);
        }
      }
      return {
        marks,
        hitRows,
        pan: queryPan,
        focus: { x: colX(at.col) + (COL_W / 2) * adv, y: PAD_TOP + at.row * lh + lh / 2 },
      };
    });
  }

  function readColors() {
    const style = window.getComputedStyle(stage);
    colors = {
      wall: style.getPropertyValue('--wall').trim(),
      ink: style.getPropertyValue('--fg').trim(),
      bg: style.getPropertyValue('--bg').trim(),
      label: style.getPropertyValue('--muted').trim(),
      mark: style.getPropertyValue('--yellow').trim(),
      onMark: style.getPropertyValue('--on-yellow').trim(),
    };
  }

  function measure() {
    const box = stage.getBoundingClientRect();
    if (box.width === 0 || box.height === 0) return;
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    viewW = box.width;
    viewH = box.height;
    const narrow = viewW < 700;
    size = narrow ? 12 : 13;
    lh = narrow ? 17 : 18;
    radius = narrow ? 84 : 128;
    originX = parseFloat(window.getComputedStyle(words).paddingLeft) || 16;
    canvas.width = Math.round(viewW * dpr);
    canvas.height = Math.round(viewH * dpr);
    ctx.font = font(400);
    adv = ctx.measureText('0').width;
    rowCount = Math.ceil((viewH - PAD_TOP) / lh) + 1;
    readColors();
    buildGrid();
    buildPlans();
    const reach = viewW - originX + Math.max(...plans.map((plan) => plan.pan));
    layerCols = Math.min(COLUMNS.length, Math.ceil(reach / (PITCH * adv)));
    pale = layer(colors.wall, colors.label);
    ink = layer(colors.ink, colors.label);
    inverse = layer(colors.bg, colors.bg);
    lens = null;
    lastKey = '';
    ready = true;
    paint(0);
  }

  /** Cell-snapped disc around the lens: the rows of text inside the radius. */
  function lensPath(r) {
    const path = new Path2D();
    const base = originX - pan;
    const first = Math.floor((lens.y - r - PAD_TOP) / lh);
    const lastRow = Math.ceil((lens.y + r - PAD_TOP) / lh);
    for (let row = first; row <= lastRow; row++) {
      const dy = PAD_TOP + row * lh + lh / 2 - lens.y;
      if (Math.abs(dy) >= r) continue;
      const half = Math.sqrt(r * r - dy * dy);
      const x0 = base + Math.floor((lens.x - half - base) / adv) * adv;
      const x1 = base + Math.ceil((lens.x + half - base) / adv) * adv;
      path.rect(x0, PAD_TOP + row * lh, x1 - x0, lh);
    }
    return path;
  }

  function drawLayer(source) {
    ctx.drawImage(source, 0, 0, source.width, source.height, originX - pan, PAD_TOP, source.width / dpr, source.height / dpr);
  }

  function drawWall(index, lt, still) {
    const plan = plans[index];
    const marksOn = still ? plan.marks.length : plan.marks.filter((m) => lt >= m.at).length;
    const hitsOn = still ? plan.hitRows.length : clamp(Math.floor((lt - HITS_AT) / HIT_STEP) + 1, 0, plan.hitRows.length);
    const sweeping = !still && lt >= SEND_AT && lt < SEND_AT + SWEEP_MS;
    const frontX = sweeping ? ((lt - SEND_AT) / SWEEP_MS) * viewW : -1;
    const key = `${index}|${marksOn}|${hitsOn}|${Math.round(lens.x * 2)}|${Math.round(lens.y * 2)}|${Math.round(pan * 2)}|${Math.round(frontX)}`;
    if (key === lastKey) return;
    lastKey = key;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, viewW, viewH);
    drawLayer(pale);

    // The front of the search: one column of text, lit as it passes.
    if (sweeping) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(frontX - adv, 0, adv * 2, viewH);
      ctx.clip();
      ctx.globalAlpha = 0.7;
      drawLayer(ink);
      ctx.restore();
    }

    // The lines the answer cites: ink, with the marker bar on their left.
    const base = originX - pan;
    for (let i = 0; i < hitsOn; i++) {
      const { col, row } = plan.hitRows[i];
      const sx = colX(col);
      ctx.drawImage(ink, sx * dpr, row * lh * dpr, COL_W * adv * dpr, lh * dpr, base + sx, PAD_TOP + row * lh, COL_W * adv, lh);
    }

    // The lens: a disc of ink, cut along the character cells, with the text inside reversed.
    const disc = lensPath(radius);
    ctx.fillStyle = colors.ink;
    ctx.fill(disc);
    ctx.save();
    ctx.clip(disc);
    drawLayer(inverse);
    ctx.restore();

    ctx.fillStyle = colors.mark;
    for (let i = 0; i < hitsOn; i++) {
      const { col, row } = plan.hitRows[i];
      ctx.fillRect(base + colX(col) - 10, PAD_TOP + row * lh, 4, lh);
    }

    // Matches: the highlighter.
    ctx.font = font(400);
    ctx.textBaseline = 'middle';
    for (const m of plan.marks) {
      if (!still && lt < m.at) continue;
      const x = base + m.x;
      const y = PAD_TOP + m.row * lh;
      ctx.fillStyle = colors.mark;
      ctx.fillRect(x - 1, y + 1, m.text.length * adv + 2, lh - 2);
      ctx.fillStyle = colors.onMark;
      ctx.fillText(m.text, x, y + lh / 2 + 1);
    }
  }

  function drawAgent(index, lt, still) {
    const query = QUERIES[index];
    if (index !== shownQuery) {
      shownQuery = index;
      shownTyped = -1;
      shownLines = -1;
      toolEl.textContent = query.tool;
      keyEl.textContent = query.key;
      answerEl.innerHTML = answerHtml(query);
      lineEls = [...answerEl.children];
    }
    const typed = still ? query.value.length : Math.round(clamp((lt - TYPE_AT) / (TYPE_END - TYPE_AT), 0, 1) * query.value.length);
    if (typed !== shownTyped) {
      shownTyped = typed;
      argEl.textContent = query.value.slice(0, typed);
    }
    caretEl.hidden = still || lt >= SEND_AT;
    const lines = still ? lineEls.length : clamp(Math.floor((lt - ANSWER_AT) / ANSWER_STEP) + 1, 0, lineEls.length);
    if (lines !== shownLines) {
      shownLines = lines;
      lineEls.forEach((el, i) => el.toggleAttribute('data-on', i < lines));
    }
  }

  /** Draw the loop at its time; `dt` ms have passed since the last frame (0: nothing eases). */
  function paint(dt) {
    if (!ready) return;
    const still = reduced.matches;
    const t = still ? POSTER_MS : loopT;
    const index = Math.floor(t / QUERY_MS);
    const lt = t - index * QUERY_MS;
    // Until a call is sent, the wall stays where the call before it left it.
    const sent = still || lt >= SEND_AT + 150;
    const aim = plans[sent ? index : (index + QUERIES.length - 1) % QUERIES.length];
    // At rest the lens floats a little around the answer.
    const rest = {
      x: originX - aim.pan + aim.focus.x + Math.sin((t / 7400) * Math.PI * 2) * radius * 0.3,
      y: aim.focus.y + Math.sin((t / 5300) * Math.PI * 2 + 1) * radius * 0.12,
    };
    const target = pointer ? { x: pointer.x, y: pointer.y } : rest;
    if (lens === null || still || dt === 0) {
      pan = aim.pan;
      lens = target;
    } else {
      const follow = 1 - Math.exp(-dt / (pointer ? 90 : 340));
      lens.x += (target.x - lens.x) * follow;
      lens.y += (target.y - lens.y) * follow;
      if (!pointer) pan += (aim.pan - pan) * (1 - Math.exp(-dt / 420));
    }
    drawWall(index, lt, still);
    drawAgent(index, lt, still);
  }

  const advancing = () => playing && !reduced.matches;
  const running = () => ready && visible && !document.hidden && (advancing() || (pointer !== null && !reduced.matches));

  function frame(now) {
    raf = 0;
    // The rAF timestamp is the frame's start, which can precede the performance.now() taken in
    // schedule(): never let time run backwards (a negative loopT has no call). At least 1 ms, as 0
    // means "snap" to paint().
    const dt = clamp(now - last, 1, 100);
    last = now;
    if (advancing()) loopT = (loopT + dt) % LOOP_MS;
    paint(dt);
    schedule();
  }

  function schedule() {
    if (raf || !running()) return;
    last = performance.now();
    raf = requestAnimationFrame(frame);
  }

  function update() {
    button.hidden = reduced.matches;
    button.setAttribute('aria-pressed', String(!playing));
    buttonLabel.textContent = playing ? 'Pause animation' : 'Play animation';
    if (running()) schedule();
    else if (raf) {
      cancelAnimationFrame(raf);
      raf = 0;
    }
    lastKey = '';
    paint(0);
  }

  button.addEventListener('click', () => {
    playing = !playing;
    update();
  });
  stage.addEventListener('pointermove', (event) => {
    if (event.pointerType !== 'mouse') return;
    const box = canvas.getBoundingClientRect();
    pointer = { x: event.clientX - box.left, y: event.clientY - box.top };
    if (reduced.matches) {
      lastKey = '';
      paint(0);
    } else schedule();
  });
  stage.addEventListener('pointerleave', () => {
    pointer = null;
    if (reduced.matches) {
      lastKey = '';
      paint(0);
    } else schedule();
  });
  reduced.addEventListener('change', update);
  document.addEventListener('visibilitychange', update);
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    update();
  }).observe(hero);
  // The theme toggle changes the wall's colours.
  new MutationObserver(measure).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });

  // The wall is measured in the code face, so it waits for it.
  Promise.all([document.fonts.load('400 13px "Commit Mono"'), document.fonts.load('700 13px "Commit Mono"')])
    .catch(() => {})
    .then(() => {
      new ResizeObserver(measure).observe(stage);
      measure();
      update();
    });
}

const hero = document.querySelector('[data-hero]');
if (hero) startHero(hero);
