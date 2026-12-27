import { Icon, Input } from '@midgard/design-system';

/** The top bar's search box, over what the screen lists. [AC-M-4] */
export function ConsoleSearch({ placeholder, value, onChange }: { placeholder: string; value: string; onChange: (v: string) => void }) {
  return (
    <Input
      mono
      size="sm"
      aria-label={placeholder}
      placeholder={placeholder}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      prefix={<Icon name="search" size={14} color="var(--text-faint)" />}
      style={{ width: 'min(280px, 42vw)' }}
    />
  );
}
