import { Facts } from '@midgard/ui-shared';
import { JobTable } from './JobTable';
import { count, marking } from './jobs';

/* Datasets: what each job keeps of its source, by its columns, and the version its last
 * good run read. The rows themselves stay in the worker's sealed store. [FR-F-3] */
export function DatasetsLive() {
  return (
    <JobTable
      active="datasets"
      title="Datasets"
      icon="table"
      minWidth={670}
      columns={() => [
        { header: 'Dataset', key: 'id', mono: true },
        { header: 'Columns', cell: (j) => String(j.columns.length), mono: true, width: 100 },
        { header: 'Rows last read', cell: (j) => count(j.last?.rows), mono: true, width: 130 },
        { header: 'Version', cell: (j) => j.last?.version?.slice(0, 12) ?? '—', mono: true, width: 150 },
        { header: 'Marking', cell: (j) => marking(j.marking), width: 160 },
      ]}
      detail={(j) => (
        <>
          <Facts rows={[['Version', j.last?.version], ['Marking', marking(j.marking)]]} />
          <h3 className="mg-label" style={{ color: 'var(--text-muted)', margin: 0 }}>COLUMNS</h3>
          <Facts rows={j.columns.map((c) => [c.name, `${c.type}${c.nullable ? ', may be empty' : ''}`] as const)} />
        </>
      )}
    />
  );
}
