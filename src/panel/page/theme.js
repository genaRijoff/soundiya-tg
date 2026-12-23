'use strict';
// Light or dark: as the system has it, or as chosen with the button (kept in this browser). Loaded
// before the page is drawn, so the other look never flashes; app.css reads `data-theme`.
(() => {
  const SYSTEM = matchMedia('(prefers-color-scheme: dark)');
  const CALM = matchMedia('(prefers-reduced-motion: reduce)');
  let chosen = '';        // light, dark, or '': as the system
  try { const v = localStorage.getItem('theme'); if (v === 'light' || v === 'dark') chosen = v; } catch (e) { /* not kept */ }
  const system = () => SYSTEM.matches ? 'dark' : 'light';
  const other = () => (chosen || system()) === 'dark' ? 'light' : 'dark';
  function show() {
    const now = chosen || system();
    document.documentElement.dataset.theme = now;
    document.querySelector('meta[name="theme-color"]').content = now === 'dark' ? '#0b0b14' : '#f5f5f7';
    const label = now === 'dark' ? 'Светлая тема' : 'Тёмная тема';
    document.querySelectorAll('.themebtn').forEach(b => {
      const text = b.querySelector('span');
      if (text) text.textContent = label; else { b.title = label; b.setAttribute('aria-label', label); }
    });
  }
  // Back to what the system has: from then on it follows the system again.
  function turn() {
    const next = other();
    chosen = next === system() ? '' : next;
    try { if (chosen) localStorage.setItem('theme', chosen); else localStorage.removeItem('theme'); } catch (e) { /* not kept */ }
    if (document.startViewTransition && !CALM.matches) document.startViewTransition(show); else show();
  }
  show();
  SYSTEM.addEventListener('change', show);
  document.addEventListener('DOMContentLoaded', show);
  document.addEventListener('click', e => { if (e.target.closest('.themebtn')) turn(); });
})();
