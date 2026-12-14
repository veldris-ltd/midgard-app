/* Keyboard access to scrolling regions (WCAG 2.1.1, axe `scrollable-region-focusable`).
 * A table or panel whose content overflows must be reachable by keyboard so it can be
 * scrolled with the arrow keys. The consoles have dozens of such containers, most of
 * which scroll only at some sizes (a narrow window, 200% text); a fixed tab stop on every
 * one would add dead stops. So the console shell watches its own content: an element
 * that actually scrolls, and has no focusable content of its own, gets a tab stop and a
 * name; once it no longer scrolls, both are taken away again. Elements that set their
 * own tabindex are never touched. [FR-C-3] [AC-C-11] */

const MARK = 'data-mg-scroll-focus';
const FOCUSABLE = 'a[href], button, input, select, textarea, [tabindex]:not([tabindex="-1"]), [contenteditable="true"]';

function scrolls(el: HTMLElement): boolean {
  const cs = getComputedStyle(el);
  const x = /(auto|scroll)/.test(cs.overflowX) && el.scrollWidth > el.clientWidth;
  const y = /(auto|scroll)/.test(cs.overflowY) && el.scrollHeight > el.clientHeight;
  return x || y;
}

/** A name for a region: its table's caption or label, else its first heading, else plain words. */
function nameFor(el: HTMLElement): string {
  const table = el.querySelector('table');
  const tableName = table?.getAttribute('aria-label') ?? table?.querySelector('caption')?.textContent?.trim();
  if (tableName) return `${tableName}, scrollable`;
  const heading = el.querySelector('h1, h2, h3, h4, [role="heading"]')?.textContent?.trim();
  if (heading) return `${heading.slice(0, 60)}, scrollable`;
  return table ? 'Table, scrollable' : 'Scrollable content';
}

/** An element with its own landmark or widget role keeps it; only plain containers get `region`. */
function plain(el: HTMLElement): boolean {
  return !el.getAttribute('role') && ['DIV', 'SECTION', 'UL', 'OL', 'PRE'].includes(el.tagName);
}

function update(root: HTMLElement): void {
  for (const el of root.querySelectorAll<HTMLElement>('*')) {
    const ours = el.hasAttribute(MARK);
    if (!ours && el.hasAttribute('tabindex')) continue;
    // A region whose content can take focus is reachable already.
    const want = scrolls(el) && !el.querySelector(FOCUSABLE);
    if (want && !ours) {
      el.setAttribute(MARK, plain(el) ? 'region' : 'focus');
      el.tabIndex = 0;
      if (plain(el)) el.setAttribute('role', 'region');
      if (!el.getAttribute('aria-label') && !el.getAttribute('aria-labelledby')) {
        el.setAttribute('aria-label', nameFor(el));
        el.setAttribute(`${MARK}-name`, '');
      }
    } else if (!want && ours) {
      if (el.getAttribute(MARK) === 'region') el.removeAttribute('role');
      if (el.hasAttribute(`${MARK}-name`)) el.removeAttribute('aria-label');
      el.removeAttribute('tabindex');
      el.removeAttribute(MARK);
      el.removeAttribute(`${MARK}-name`);
    }
  }
}

/** Keep `root`'s scrolling regions keyboard-reachable as its content and size change.
 *  Returns the function that stops watching. */
export function keepScrollRegionsFocusable(root: HTMLElement): () => void {
  let pending = 0;
  const schedule = () => {
    if (pending) return;
    pending = window.setTimeout(() => {
      pending = 0;
      update(root);
    }, 250);
  };
  const mutations = new MutationObserver(schedule);
  // Only structure: attribute changes would include this function's own.
  mutations.observe(root, { childList: true, subtree: true, characterData: true });
  const sizes = new ResizeObserver(schedule);
  sizes.observe(root);
  window.addEventListener('resize', schedule);
  // Text that grows without the DOM changing: web fonts arriving, or the page's text
  // size changing (the root element's style or class).
  const page = new MutationObserver(schedule);
  page.observe(document.documentElement, { attributes: true, attributeFilter: ['style', 'class'] });
  document.fonts?.addEventListener('loadingdone', schedule);
  void document.fonts?.ready.then(schedule);
  schedule();
  return () => {
    window.clearTimeout(pending);
    mutations.disconnect();
    page.disconnect();
    sizes.disconnect();
    window.removeEventListener('resize', schedule);
    document.fonts?.removeEventListener('loadingdone', schedule);
  };
}
