import * as React from 'react';
import { Icon, ProductMark } from '@midgard/design-system';
import { NOT_YET } from './apps';
import { useSession } from './AuthGate';
import type { ConsoleProduct } from './nav';

/* AppSwitcher — the product's name in the top bar, which opens the server's other apps.
 * They are links, so they can be reached by keyboard and opened in a tab of their own; a
 * plain click keeps the session. Below them are the suite's apps that cannot be opened
 * here, each saying why, as plain text: there is nothing to press. Until the server has
 * said what it runs, and in a demonstration, it is the name alone. [RC-37] */
export function AppSwitcher({ product }: { product: ConsoleProduct }): React.ReactElement {
  const { apps } = useSession();
  const [open, setOpen] = React.useState(false);
  const root = React.useRef<HTMLDivElement>(null);
  const button = React.useRef<HTMLButtonElement>(null);

  React.useEffect(() => {
    if (!open) return undefined;
    const links = root.current;
    (links?.querySelector<HTMLElement>('a:not([aria-current])') ?? links?.querySelector('a'))?.focus();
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
  if (apps.length === 0) return mark;
  return (
    <div ref={root} style={{ position: 'relative' }}>
      <button
        ref={button}
        type="button"
        aria-expanded={open}
        aria-controls="mg-apps"
        title="Apps"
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
            position: 'absolute', left: 0, top: 'calc(100% + 8px)', zIndex: 200, width: 'min(320px, calc(100vw - 24px))',
            maxHeight: 'calc(100vh - 80px)', overflowY: 'auto',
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
          <ul
            aria-label="Not available here yet"
            style={{ listStyle: 'none', margin: '4px 0 0', padding: '4px 0 0', borderTop: '1px solid var(--border)' }}
          >
            {NOT_YET.map(({ id, why }) => (
              <li
                key={id}
                style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10, padding: '7px 10px' }}
              >
                <ProductMark product={id} size="sm" style={{ opacity: 0.55 }} />
                <span style={{ fontSize: 11, lineHeight: 1.3, textAlign: 'right', color: 'var(--text-muted)' }}>{why}</span>
              </li>
            ))}
          </ul>
        </nav>
      )}
    </div>
  );
}
