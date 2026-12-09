// The seven affordances the shells declare (accessibility.toml), and the axe-core rules
// whose violations fail each: one map for every axe-driven audit (the web and extension
// shells in a browser, the Windows client in WebView2), so their records line up 1:1
// with the declarations. [FR-C-3] [AC-C-11] [RC-49]
export const AFFORDANCE_TAGS = {
  screen_reader_labels: ['aria-*', 'label', 'image-alt', 'button-name', 'link-name'],
  contrast_aa: ['color-contrast'],
  focus_order: ['tabindex', 'focus-order-semantics'],
  keyboard_navigation: ['focusable-content', 'scrollable-region-focusable'],
  hit_target_size: ['target-size'],
  // Dynamic Type / reduced-motion are validated by rendering the shell under an
  // emulated large-text / prefers-reduced-motion media state and checking no
  // overflow/animation violations appear.
  dynamic_type: ['text-spacing', 'meta-viewport'],
  reduced_motion: ['css-orientation-lock'],
};

/** The WCAG levels every axe audit runs. */
export const AXE_TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];

/** Each affordance's result, `pass` or `fail`, from the ids of the violated rules. */
export function affordanceResults(violatedIds) {
  const violated = new Set(violatedIds);
  const result = (affordance) => {
    const rules = AFFORDANCE_TAGS[affordance] || [];
    const hit = rules.some((r) => (r.endsWith('*') ? [...violated].some((v) => v.startsWith(r.slice(0, -1))) : violated.has(r)));
    return hit ? 'fail' : 'pass';
  };
  return Object.fromEntries(Object.keys(AFFORDANCE_TAGS).map((a) => [a, result(a)]));
}
