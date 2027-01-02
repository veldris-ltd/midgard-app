/* The front door's styles, from the design tokens alone. Its motion is longer than the
 * interface timings (120 to 360 ms) on purpose, for this page only; `reduce` stops all
 * of it. A string, because the consoles' policy allows style elements and no others
 * outside their own files. [AC-C-11] */
export const FRONT_DOOR_CSS = `
.fd{position:fixed;inset:0;z-index:50;overflow:auto;background:var(--bg-page);color:var(--text-body);font:400 16px/1.6 var(--font-sans);transition:background-color .5s var(--ease-out)}
.fd::before{content:"";position:fixed;inset:0;pointer-events:none;background-image:linear-gradient(var(--grid-line) 1px,transparent 1px),linear-gradient(90deg,var(--grid-line) 1px,transparent 1px);background-size:48px 48px;transition:opacity .4s var(--ease-out)}
.fd canvas{position:fixed;inset:0;width:100%;height:100%;pointer-events:none}
.fd-page{position:relative;min-height:100%;display:grid;grid-template-rows:auto 1fr auto;transition:opacity .3s var(--ease-out)}
.fd-open{background-color:transparent;pointer-events:none;overflow:hidden}
.fd-open::before,.fd-open .fd-page{opacity:0}
.fd-open canvas{opacity:0;transition:opacity .5s .45s var(--ease-out)}
.fd-head,.fd-foot{display:flex;align-items:center;gap:16px;padding:22px clamp(18px,4vw,56px)}
.fd-mark{display:flex;align-items:center;gap:11px;margin-right:auto;font:700 16px/1 var(--font-display);letter-spacing:.07em;color:var(--text-heading)}
.fd-tile{width:34px;height:34px;border-radius:9px;border:1px solid var(--border-strong);background:var(--accent-tint);color:var(--accent-hover);display:grid;place-items:center;font:800 17px/1 var(--font-display)}
.fd-live{display:flex;align-items:center;gap:9px;font-size:13px;color:var(--text-muted)}
.fd-dot{flex:none;width:8px;height:8px;border-radius:50%;background:var(--secure);position:relative}
.fd-dot::after{content:"";position:absolute;inset:0;border-radius:50%;background:inherit;animation:fd-ping 2.8s var(--ease-out) infinite}
.fd-dot[data-down]{background:var(--warn)}.fd-dot[data-down]::after{animation:none}
.fd-main{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1.15fr);align-items:center;gap:32px;padding:0 clamp(18px,4vw,56px)}
.fd h1{font:800 clamp(2.2rem,4.5vw,4.1rem)/1.06 var(--font-display);letter-spacing:-.02em;color:var(--text-heading);margin:0;text-wrap:balance}
.fd h1 span{display:block}.fd h1 span+span{color:var(--text-muted)}
.fd-hero p{max-width:44ch;margin:22px 0 0;font-size:1.0625rem;line-height:1.7}
.fd-up{animation:fd-up .7s var(--ease-out) both}.fd-d1{animation-delay:.08s}.fd-d2{animation-delay:.18s}.fd-d3{animation-delay:.3s}
.fd-stand{display:grid;place-items:center;padding:12px 0}
.fd-card{width:min(384px,100%);background:color-mix(in srgb,var(--surface-card) 86%,transparent);backdrop-filter:var(--blur-panel);-webkit-backdrop-filter:var(--blur-panel);border:1px solid var(--border);border-radius:16px;padding:30px;box-shadow:0 20px 50px rgba(0,0,0,.35)}
.mode-light .fd-card{box-shadow:0 20px 50px rgba(10,11,13,.14)}
.fd-view{animation:fd-in .36s var(--ease-out)}
.fd h2{font:700 1.5rem/1.2 var(--font-display);color:var(--text-heading);margin:0 0 6px}
.fd-sub{margin:0 0 22px;font-size:.9375rem;color:var(--text-muted);line-height:1.55}
.fd-field{display:block;margin-bottom:16px;font:500 14px/1.4 var(--font-sans)}
.fd-field input{display:block;width:100%;margin-top:7px;height:48px;border-radius:10px;border:1px solid var(--text-faint);background:var(--bg-page);color:var(--text-heading);padding:0 14px;font:400 16px var(--font-sans);transition:border-color .12s,box-shadow .2s}
.fd-field input:focus{outline:0;border-color:var(--accent);box-shadow:0 0 0 3px var(--focus-ring)}
.fd-field small{display:block;margin-top:6px;font-size:13px;font-weight:400;color:var(--text-muted)}
.fd-mono input{font-family:var(--font-mono);font-size:15px}
.fd-secret{position:relative}.fd-secret input{padding-right:70px}
.fd-secret button{position:absolute;right:6px;top:32px;height:36px;padding:0 10px;border:0;border-radius:7px;background:none;color:var(--text-muted);font:500 13px var(--font-sans);cursor:pointer}
.fd-secret button:hover{color:var(--text-heading)}
.fd-go{width:100%;height:50px;border:0;border-radius:10px;background:var(--accent);color:var(--text-on-accent);font:600 16px var(--font-sans);cursor:pointer;margin-top:6px;transition:filter .12s,box-shadow .2s}
.fd-go:hover{filter:brightness(1.08);box-shadow:0 0 28px -6px var(--accent-glow)}
.fd-go:active{background:var(--accent-press)}
.fd-go:disabled{background:var(--border);color:var(--text-muted);cursor:not-allowed;box-shadow:none;filter:none}
.fd-microsoft{width:100%;min-height:50px;border:1px solid var(--border-strong);border-radius:10px;background:var(--bg-page);color:var(--text-heading);font:600 16px var(--font-sans);cursor:pointer;display:flex;align-items:center;justify-content:center;gap:12px;margin-bottom:10px;padding:8px 14px;transition:border-color .12s,box-shadow .2s}
.fd-microsoft:hover{border-color:var(--text-faint);box-shadow:0 0 28px -10px var(--accent-glow)}
.fd-or{display:flex;align-items:center;gap:12px;margin:16px 0;font-size:13px;color:var(--text-muted)}
.fd-or::before,.fd-or::after{content:"";flex:1;height:1px;background:var(--border)}
.fd button:focus-visible{outline:2px solid var(--accent-hover);outline-offset:3px;box-shadow:none}
.fd-links{display:flex;flex-wrap:wrap;justify-content:space-between;gap:6px 16px;margin-top:14px}
.fd-links button{background:none;border:0;color:var(--text-body);font:400 14px var(--font-sans);text-decoration:underline;text-underline-offset:4px;text-decoration-color:var(--border-strong);cursor:pointer;padding:6px 0;min-height:32px}
.fd-links button:hover{color:var(--text-heading);text-decoration-color:var(--accent)}
.fd-code{display:grid;grid-template-columns:repeat(6,1fr);gap:8px;position:relative;margin-bottom:18px}
.fd-code i{height:58px;border:1px solid var(--text-faint);border-radius:10px;background:var(--bg-page);display:grid;place-items:center;font:500 24px var(--font-mono);color:var(--text-heading);transition:border-color .12s,box-shadow .2s}
.fd-code:focus-within i[data-at]{border-color:var(--accent);box-shadow:0 0 0 3px var(--focus-ring)}
.fd-code input{position:absolute;inset:0;width:100%;height:100%;opacity:0;cursor:text;font-size:16px}
.fd-msg{margin:0 0 16px;padding:11px 13px;border:1px solid var(--border-strong);border-radius:10px;font-size:14px;line-height:1.5;color:var(--text-heading);animation:fd-in .2s var(--ease-out)}
.fd-msg[role=alert]{border-color:var(--accent)}
.fd-bar{height:2px;background:var(--border);overflow:hidden;border-radius:2px;margin:24px 0 4px}
.fd-bar::after{content:"";display:block;height:100%;width:38%;background:var(--accent);animation:fd-run 1.1s var(--ease-in-out) infinite}
.fd-qr{display:block;width:196px;margin:0 auto 14px;background:#fff;border-radius:10px}
.fd-key{margin:0 0 16px;font-size:14px;line-height:1.55}
.fd-key code{display:block;margin:6px 0;padding:9px 11px;border:1px solid var(--border-strong);border-radius:8px;font:500 14px/1.6 var(--font-mono);color:var(--text-heading);overflow-wrap:anywhere;user-select:all}
.fd-foot{font-size:13px;color:var(--text-muted)}
@keyframes fd-ping{to{transform:scale(3.2);opacity:0}}
@keyframes fd-up{from{opacity:0;transform:translateY(16px)}}
@keyframes fd-in{from{opacity:0;transform:translateX(18px)}}
@keyframes fd-run{from{transform:translateX(-100%)}to{transform:translateX(270%)}}
@media(max-width:900px){.fd-main{grid-template-columns:minmax(0,1fr);gap:8px;padding-bottom:24px}.fd-hero{padding-top:12px}.fd-hero p{display:none}.fd h1{font-size:clamp(1.8rem,7.4vw,2.8rem)}.fd-stand{min-height:520px}.fd-head{padding-block:16px}.fd-live span:last-child{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)}}
@media(max-width:360px){.fd-card{padding:22px 18px}.fd-code{gap:5px}}
@media(prefers-reduced-motion:reduce){.fd,.fd *,.fd::before,.fd *::before,.fd *::after{animation:none!important;transition:none!important}}
`;
