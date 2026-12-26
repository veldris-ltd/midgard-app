/* What a platform page (Identity, Keys, Compute, Observability, Resilience, SDK) may
 * show. The subsystems behind them are not wired to the gateway yet: a gateway serving
 * an enclosure answers each with an empty list, and only a development gateway or the
 * offline demo answers with invented examples. An empty answer is therefore "not
 * connected", never "you have none", so no figure is drawn from it, and a failed read is
 * neither. [AC-M-4] */
export type PlatformView = 'loading' | 'failed' | 'not-connected' | 'examples';

export function platformView(read: { data: readonly unknown[] | null; loading: boolean; error: Error | null }): PlatformView {
  if (read.loading) return 'loading';
  if (read.error || !read.data) return 'failed';
  return read.data.length ? 'examples' : 'not-connected';
}
