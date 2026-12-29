import { Facts } from '@midgard/ui-shared';
import { JobTable } from './JobTable';
import { count, marking } from './jobs';

/* Object projection: which column becomes which property of which object, and the links
 * drawn from a row. [FR-F-4] */
export function ProjectionLive() {
  return (
    <JobTable
      active="projection"
      title="Object projection"
      icon="boxes"
      minWidth={640}
      columns={() => [
        { header: 'Object type', cell: (j) => j.object.type, mono: true },
        { header: 'From job', key: 'id', mono: true, width: 130 },
        { header: 'Key column', cell: (j) => j.object.key, mono: true, width: 120 },
        { header: 'Properties', cell: (j) => String(j.object.properties.length), mono: true, width: 110 },
        { header: 'Links', cell: (j) => String(j.links.length), mono: true, width: 90 },
      ]}
      detail={(j) => (
        <>
          <Facts
            rows={[
              ['Object type', j.object.type],
              ['Key column', j.object.key],
              ['Marking', marking(j.marking)],
              ['Objects', count(j.last?.objects)],
              ['Links', count(j.last?.links)],
            ]}
          />
          <h3 className="mg-label" style={{ color: 'var(--text-muted)', margin: 0 }}>PROPERTY FROM COLUMN</h3>
          <Facts rows={j.object.properties.map((p) => [p.name, p.column] as const)} />
          {j.links.length > 0 && <h3 className="mg-label" style={{ color: 'var(--text-muted)', margin: 0 }}>LINKS, COLUMN TO COLUMN</h3>}
          <Facts rows={j.links.map((l) => [l.type, `${l.from} → ${l.to}`] as const)} />
        </>
      )}
    />
  );
}
