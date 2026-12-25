// Motion for both panels, drawn from what the data did: what changes lights up
// and settles, what works sends pulses, what arrives is printed. Stepped, like
// the console it draws, which also keeps the endless ones cheap. The panels draw
// everything again on every answer, so the values shown last are kept here.
"use strict";

const calm = matchMedia("(prefers-reduced-motion: reduce)");
const EASE = "cubic-bezier(0.16, 1, 0.3, 1)";
const lit = new Map(); // key -> the last value shown

// Movement: none for those who asked for less of it, nor where nobody looks.
function move(node, frames, options) {
  if (calm.matches || document.hidden) return null;
  return node.animate(frames, { easing: EASE, ...options });
}

// While a button is held down nothing is redrawn: one replaced between the
// press and the release would lose the click. At most 10 s, in case the
// release never comes.
let pressed = 0, waiting = null;
addEventListener("pointerdown", (event) => {
  if (event.target.closest?.("a, button, label, summary, input[type=checkbox]")) pressed = Date.now();
}, true);
for (const over of ["pointerup", "pointercancel", "blur"]) {
  // `blur` only of the window: without capturing, a control's does not come.
  addEventListener(over, () => setTimeout(() => {
    const redraw = waiting;
    pressed = 0;
    waiting = null;
    if (redraw) keepFocus(redraw);
  }));
}

// A redraw replaces the rows: keyboard focus goes back to the same control
// of the same row (by its data-key), not to the top of the page.
function keepFocus(redraw) {
  if (Date.now() - pressed < 10000) {
    waiting = redraw;
    return;
  }
  const was = document.activeElement;
  const row = was?.closest?.("[data-key]");
  const box = row?.parentElement?.id;
  const controls = (node) => [...node.querySelectorAll("a, button, input, select, textarea, [tabindex]")];
  const at = row ? controls(row).indexOf(was) : -1;
  redraw();
  if (!box || was.isConnected) return;
  const again = [...(document.getElementById(box)?.children ?? [])].find((node) => node.dataset.key === row.dataset.key);
  const target = again && (at < 0 ? again : controls(again)[at]);
  target?.focus({ preventScroll: true });
}

// A change of light, kept for everyone: it says what changed.
function glow(node) {
  if (!document.hidden) node.animate([{ backgroundColor: "var(--color-title)" }, { backgroundColor: "transparent" }], { duration: 900, easing: "steps(9)" });
}

// A figure counts from what it showed to what it is.
function tally(node, key, value, write, whole = false) {
  const from = lit.get(key);
  lit.set(key, value);
  node.data = value == null ? "?" : write(value);
  if (from == null || value == null || write(from) === node.data) return;
  if (whole) requestAnimationFrame(() => { if (node.isConnected) glow(node.parentElement); });
  if (calm.matches || document.hidden) return;
  const start = performance.now();
  const step = (now) => {
    const done = Math.min(1, (now - start) / 420);
    node.data = write(done === 1 ? value : from + (value - from) * (1 - (1 - done) ** 3));
    if (done < 1 && node.isConnected) requestAnimationFrame(step);
  };
  step(start);
}

// A bar grows or shrinks from where it was.
function slide(node, key, percent) {
  const from = lit.get(key);
  lit.set(key, percent);
  if (from == null || !percent || Math.abs(from - percent) < 0.2) return;
  move(node, [{ transform: `scaleX(${from / percent})` }, { transform: "none" }], { duration: 420 });
}

// A list drawn again: what is new is printed, the rest makes room.
// `key` tells rows apart; without rows from before, nothing moves.
function arrive(box, key) {
  const rows = [...box.children].filter((row) => row.dataset.key);
  const before = lit.get(key);
  lit.set(key, new Map(rows.map((row) => [row.dataset.key, row.offsetTop])));
  if (!before || !box.offsetParent) return;
  for (const row of rows) {
    const top = before.get(row.dataset.key);
    if (top == null) {
      glow(row);
      move(row, [{ clipPath: "inset(0 100% 0 0)" }, { clipPath: "inset(0)" }], { duration: 480, easing: "steps(24)" });
    } else if (top !== row.offsetTop) {
      move(row, [{ transform: `translateY(${top - row.offsetTop}px)` }, { transform: "none" }], { duration: 260 });
    }
  }
}

const windows = () => [...document.querySelectorAll(".grid > .win, .grid > .tile")].filter((win) => win.offsetParent);

// A section opens: its windows are drawn from the title down, its charts from the left.
function enter(delay = 0) {
  windows().forEach((win, i) => {
    const wait = delay + Math.min(i, 8) * 35;
    move(win, [{ clipPath: "inset(0 0 100% 0)" }, { clipPath: "inset(0)" }], { duration: 300, delay: wait, fill: "backwards" });
    for (const chart of win.querySelectorAll(".chart-plot svg, .lanes, .flow")) {
      move(chart, [{ clipPath: "inset(0 100% 0 0)" }, { clipPath: "inset(0)" }], { duration: 700, delay: wait + 120, easing: "steps(32)", fill: "backwards" });
    }
    win.querySelectorAll(".tile-chart rect").forEach((bar, n) => {
      move(bar, [{ transform: "scaleY(0)" }, { transform: "none" }], { duration: 260, delay: wait + 120 + n * 25, fill: "backwards" });
    });
  });
  const title = document.querySelector("h1");
  if (title) move(title, [{ clipPath: "inset(0 100% 0 0)" }, { clipPath: "inset(0)" }], { duration: 320, delay, easing: "steps(12)", fill: "backwards" });
}

// Folding a window: the body unrolls, and the windows around it travel to their place.
function refold(body, change) {
  const before = new Map(windows().map((win) => [win, [win.offsetLeft, win.offsetTop]]));
  change();
  if (!body.hidden) move(body, [{ clipPath: "inset(0 0 100% 0)" }, { clipPath: "inset(0)" }], { duration: 260 });
  for (const [win, [x, y]] of before) {
    const dx = x - win.offsetLeft, dy = y - win.offsetTop;
    if (win.offsetParent && (dx || dy)) move(win, [{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "none" }], { duration: 260 });
  }
}

// The endless ones start again with each drawing: all follow one clock, so they do not jump.
function together() {
  for (const animation of document.getAnimations()) {
    if (animation.effect?.getTiming().iterations === Infinity) animation.startTime = 0;
  }
}

// The penguin of the corner takes part: a hop when a job ends well, a shiver when not.
function penguin(good) {
  const hop = (y) => ({ transform: `translateY(${y}px)` }), lean = (deg) => ({ transform: `rotate(${deg}deg)` });
  move(document.querySelector(".penguin"), good ? [hop(0), hop(-12), hop(0), hop(-6), hop(0)] : [lean(0), lean(-9), lean(9), lean(-6), lean(6), lean(0)],
    { duration: good ? 620 : 420, easing: good ? "ease-in-out" : "steps(10)" });
}

document.getElementById("refresh").addEventListener("click", (event) => {
  move(event.currentTarget.querySelector(".icon"), [{ transform: "none" }, { transform: "rotate(360deg)" }], { duration: 480, easing: "steps(12)" });
});

// On a phone the styles draw a wide table as a card per row, and each cell
// carries its heading. Here because both panels load this file.
const phone = matchMedia("(max-width: 40rem)");
function nameCells() {
  if (!phone.matches) return;
  for (const table of document.querySelectorAll(".scroll-x table")) {
    const names = [...(table.tHead?.rows[0]?.cells ?? [])].map((th) => th.textContent);
    for (const row of table.tBodies[0]?.rows ?? []) {
      if (row.cells.length === names.length) for (const [i, cell] of [...row.cells].entries()) if (names[i] && cell.tagName === "TD") cell.dataset.label = names[i];
    }
  }
}
phone.addEventListener("change", nameCells);
new MutationObserver(nameCells).observe(document.querySelector("main") ?? document.body, { childList: true, subtree: true });
