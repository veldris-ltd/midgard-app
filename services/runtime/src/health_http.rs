//! A plain-HTTP port for liveness, readiness and metrics beside a service's PQ-mTLS
//! port. Orchestrators and in-enclosure scrapers probe it; it serves nothing else and
//! reads nothing but a request line. Its connections are capped and bounded in time
//! like every other listener's (AMN-CRY-028). [RC-33] [NFR-PRV-1] [NFR-SEC-1]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use telemetry::{HealthRegistry, MetricsRegistry};

use crate::{BoundedListener, ListenerLimits};

/// The most of a request this port reads before answering.
const MAX_HEAD: usize = 8 * 1024;

/// The health port's bounds: a few probes and a scraper at once, each with five
/// seconds to send its request line. A connection over the cap is answered 503 on the
/// accepting thread and never gets a thread, so a flood of idle connections cannot
/// exhaust the process's threads. (AMN-CRY-028) [NFR-SEC-1]
pub const HEALTH_LIMITS: ListenerLimits = ListenerLimits {
    max_connections: 16,
    read_timeout: Duration::from_secs(5),
    write_timeout: Duration::from_secs(5),
    head_deadline: Duration::from_secs(5),
};

/// Bind `addr` and answer `GET /healthz` (liveness), `GET /readyz` (200 when every
/// readiness check passes, else 503) and `GET /metrics` (Prometheus text) on a
/// background thread, within [`HEALTH_LIMITS`]. Returns the bound address.
pub fn spawn_health_port(
    addr: &str,
    health: Arc<HealthRegistry>,
    metrics: Arc<MetricsRegistry>,
) -> std::io::Result<SocketAddr> {
    spawn_health_port_within(addr, health, metrics, HEALTH_LIMITS)
}

/// [`spawn_health_port`] within `limits`, through the same bounded accept loop as the
/// edge and the mesh listeners. (AMN-CRY-028)
pub fn spawn_health_port_within(
    addr: &str,
    health: Arc<HealthRegistry>,
    metrics: Arc<MetricsRegistry>,
    limits: ListenerLimits,
) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    let bounded = BoundedListener::new("health", limits, metrics.clone());
    let deadline = limits.head_deadline;
    thread::spawn(move || {
        bounded.serve(
            listener,
            Arc::new(move |stream, _permit| {
                let _ = answer(stream, &health, &metrics, deadline);
            }),
            Arc::new(|mut stream: TcpStream| {
                let _ = stream.write_all(
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\
                      Connection: close\r\n\r\n",
                );
                // Read what the client already sent, briefly, so closing does not reset
                // the connection before it reads the refusal.
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                let mut sink = [0u8; 1024];
                for _ in 0..8 {
                    if !matches!(stream.read(&mut sink), Ok(n) if n > 0) {
                        break;
                    }
                }
            }),
        )
    });
    Ok(local)
}

fn answer(
    mut stream: TcpStream,
    health: &HealthRegistry,
    metrics: &MetricsRegistry,
    deadline: Duration,
) -> std::io::Result<()> {
    // The whole head within the deadline, however the client spaces its bytes.
    let started = Instant::now();
    let mut head = Vec::new();
    let mut buf = [0u8; 512];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_HEAD {
        let left = deadline.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Ok(());
        }
        stream.set_read_timeout(Some(left))?;
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let text = String::from_utf8_lossy(&head);
    let mut request_line = text.split_whitespace();
    let method = request_line.next().unwrap_or_default();
    let path = request_line.next().unwrap_or_default();

    let (status, content_type, body) = match (method, path) {
        ("GET", "/healthz") => (200, "application/json", health.liveness().to_json()),
        ("GET", "/readyz") => {
            let report = health.readiness();
            let status = if report.ready { 200 } else { 503 };
            (status, "application/json", report.to_json())
        }
        ("GET", "/metrics") => (200, "text/plain; version=0.0.4", metrics.render()),
        _ => (
            404,
            "application/json",
            "{\"error\":\"not found\"}".to_string(),
        ),
    };
    let reason = match status {
        200 => "OK",
        503 => "Service Unavailable",
        _ => "Not Found",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}
