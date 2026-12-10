# Monitoring, alerting and time

How a Midgard deployment is watched: what the services emit, how it is collected and
kept, what raises an alert and who receives it, and the clock everything is stamped by.
[AMN-SOC-007] [AC-RF-RT-3a] [AC-RF-OBS-1a]

| | |
|---|---|
| Owner | Operations lead (role) |
| Version | 0.1 |
| Status | Draft — awaiting approval |
| Approved | — |
| Review | 12 months after approval, or when a service's metrics or log format change |

## 1. What the services emit

- **Logs.** Each service writes one JSON line per record to stdout
  (`services/telemetry`, `StdoutJsonSink`). Every record leads with `ts`, the time it was
  made in RFC 3339 UTC with milliseconds, then `level`, `target`, `message`, the trace
  and span ids when there are any, and the record's fields. Security events (logins,
  refusals, administration) are also written to the PQ-signed audit ledger, which is
  the record of authority; the log is for operations.
- **Metrics.** Each service serves Prometheus text on its health port (`/metrics` on
  9090), with `/healthz` and `/readyz`. Who may reach the health port is set in the
  Helm values (`scraper.podLabel`, `scraper.nodeCidrs`) and, on the single server, by its loopback binding.
- **Audit.** Each ledger is hash-chained, signed and checkpointed off the server to a
  checkpoint mirror. A ledger that does not verify stops its service from starting.

## 2. Collection and retention

There is no network log sink in the product; logs leave a service only through the
container runtime.

| Deployment | Collector | Retention |
|---|---|---|
| Single server (`mg-install`) | Docker's `local` or `json-file` log driver; ship to the site's log store with the operator's collector if one is used | **90 days** of service logs. Set the driver's rotation to hold at least that, or forward and keep 90 days there |
| Kubernetes (Helm) | The cluster's node-level collector (e.g. Fluent Bit) reading container stdout | **90 days** in the cluster's log store |
| Metrics | An in-enclosure Prometheus scraping each health port | **30 days** |
| Audit ledgers | The service's own state volume, mirrored checkpoints | For the life of the enclosure (see [RETENTION.md](../compliance/RETENTION.md)) |

Logs carry principal identifiers, so the retention above is also a personal-data
retention period ([RETENTION.md](../compliance/RETENTION.md), "Logs and metrics"). An
operator who needs a different period records it in their records of processing.

## 3. Alerts and their route

The rules are [`deploy/monitoring/alert-rules.yaml`](../../deploy/monitoring/alert-rules.yaml)
(Prometheus rule format), and the route is
[`deploy/monitoring/alertmanager.yaml`](../../deploy/monitoring/alertmanager.yaml).
`tools/ci/tests/monitoring.test.sh` checks that every metric a rule names is one a
service exports.

| Concern | Alert | Severity |
|---|---|---|
| Authentication failures | `MidgardLoginFailuresHigh`, `MidgardAccountsLocking`, `MidgardSourceThrottled`, `MidgardAuthRejections` | page / ticket |
| Mesh identity misuse | `MidgardMeshRefusals` | page |
| Audit chain or store break | `MidgardServiceDown` (a store that does not verify stops its service) | page |
| Service faults | `MidgardLockPoisonRecovered`, `MidgardMetricsSeriesDropped` | ticket |
| SLO breach | `MidgardSloBreach`, `MidgardInferenceRefusals` | page / ticket |
| Clock | `MidgardClockNotSynchronised`, `MidgardClockOffset` | page / ticket |

Pages go to the **on-call** receiver, the on-call role named in
[INCIDENT_RESPONSE.md](INCIDENT_RESPONSE.md); tickets go to the operations queue. The
receivers are placeholders: each deploying organisation fills in its own endpoints.

**Not yet covered:** an audit chain break that happens while a service runs (the
verification runs at open), and per-subject anomaly detection. Both are carried by
RF-OBS-4.

## 4. Time

Every log record, audit entry and checkpoint is stamped with the host clock, so the
host clock must be synchronised to a trusted time source:

- **Requirement.** Every host that runs a Midgard service runs NTP (systemd-timesyncd,
  chrony or ntpd) against the organisation's time servers, or, in an air gap, against
  a local stratum-1 source. The offset should stay under 0.5 s.
- **Checked at install.** `mg-install check` reports whether the clock is synchronised
  (`timedatectl`).
- **Checked in operation.** `MidgardClockNotSynchronised` and `MidgardClockOffset`
  alert from node_exporter's timex collector.
