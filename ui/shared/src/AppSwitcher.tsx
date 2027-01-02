import * as React from 'react';
import { Icon, ProductMark } from '@midgard/design-system';
import { useSession } from './AuthGate';
import type { ConsoleProduct } from './nav';

/* AppSwitcher — the product's name in the top bar, which opens the server's other apps.
 * They are links, so they can be reached by keyboard and opened in a tab of their own; a
 * plain click keeps the session. Where there is nothing to switch to, or no saying, it is
 * the name alone. [RC-37] */
export function AppSwitcher({ product }: { product: ConsoleProduct }): React.ReactElement {
  const { apps } = useSession();
  const [open, setOpen] = React.useState(false);
  const root = React.useRef<HTMLDivElement>(null);
  const button = React.useRef<HTMLButtonElement>(null);

  React.useEffect(() => {
    if (!open) return undefined;
    root.current?.querySelector<HTMLAnchorElement>('a:not([aria-current])')?.focus();
    const onDown = (e: MouseEvent) => {
      if (root.current && !root.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      setOpen(false);
      button.current?.focus();
    };
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);

  const mark = <ProductMark product={product} size="sm" showDescriptor={false} />;
  if (!apps.some((a) => a.id !== product)) return mark;
  return (
    <div ref={root} style={{ position: 'relative' }}>
      <button
        ref={button}
        type="button"
        aria-expanded={open}
        aria-controls="mg-apps"
        title="Switch app"
        onClick={() => setOpen((o) => !o)}
        style={{
          display: 'inline-flex', alignItems: 'center', gap: 8, padding: '3px 8px 3px 3px', margin: '-3px 0 -3px -3px',
          border: '1px solid', borderColor: open ? 'var(--border-strong)' : 'transparent', borderRadius: 'var(--radius-md)',
          background: open ? 'var(--accent-tint)' : 'transparent', color: 'var(--text-muted)', cursor: 'pointer', font: 'inherit',
        }}
      >
        {mark}
        <Icon name="chevron-down" size={14} />
      </button>
      {open && (
        <nav
          id="mg-apps"
          aria-label="Apps on this server"
          style={{
            position: 'absolute', left: 0, top: 'calc(100% + 8px)', zIndex: 200, width: 'min(280px, calc(100vw - 24px))',
            padding: 6, display: 'flex', flexDirection: 'column', gap: 2,
            background: 'var(--surface-raised, var(--bg-raised))', border: '1px solid var(--border)',
            borderRadius: 'var(--radius-md)', boxShadow: 'var(--shadow-lg)',
          }}
        >
          {apps.map((a) => {
            const here = a.id === product;
            return (
              <a
                key={a.id}
                href={a.href}
                aria-current={here ? 'page' : undefined}
                onClick={(e) => {
                  // A new tab or window opens as any link does, at its own sign-in.
                  if (e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
                  e.preventDefault();
                  setOpen(false);
                  if (!here) a.open();
                }}
                style={{
                  display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10, padding: '8px 10px',
                  borderRadius: 'var(--radius-sm)', textDecoration: 'none', color: 'var(--text-muted)',
                  background: here ? 'var(--accent-tint)' : 'transparent',
                }}
              >
                <ProductMark product={a.id} size="sm" />
                {here && <Icon name="check" size={15} />}
              </a>
            );
          })}
        </nav>
      )}
    </div>
  );
}
