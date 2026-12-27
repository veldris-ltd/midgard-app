import { Badge } from '@midgard/design-system';

/* SampleData — marks a page whose figures are invented examples. Only a development
 * gateway (`http-gateway --dev`, services/http-gateway/src/data.rs) and the offline demo
 * serve identities, keys, compute, observability, resilience and the SDK surface; a
 * gateway serving an enclosure answers each with an empty list (see `platformView`).
 * [AC-M-4] */
export function SampleData() {
  return (
    <span title="Fixed example data served by the gateway, not this enclosure's own. The subsystem behind this page is not connected yet.">
      <Badge tone="warn">SAMPLE DATA</Badge>
    </span>
  );
}
