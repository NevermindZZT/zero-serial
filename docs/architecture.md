# zero-serial architecture

## Data plane

Each serial session owns one Tokio reader task and one Tokio writer task. The reader only performs serial reads, appends to the bounded chunk ring, publishes a Bytes item to a broadcast channel, and attempts a non-blocking log enqueue. It never writes a terminal, performs HTTP work, or waits for a slow consumer.

The RX ring tracks absolute byte cursors. The public read operation returns the next cursor actually returned, the newest available cursor, the oldest cursor still retained, and explicit gap/truncated flags. This prevents a bounded read from silently skipping data.

## Consumers

Terminal attach creates one broadcast subscription. Its IPC event task can lag or overflow independently; the serial reader continues and the terminal reports an rx_lagged event. Terminal output is merged for roughly 16 ms before flushing stdout.

The binary logger uses a bounded mpsc queue and an asynchronous writer. If disk throughput is insufficient, log_dropped increases instead of blocking RX. The raw payload remains byte-exact in each record.

MCP reads use the RX ring directly and are capped by max_read_bytes. HTTP authentication is a bearer token. MCP tool responses are JSON-RPC-compatible and wrap tool results in MCP text content.

## Control plane

The first implementation uses authenticated loopback TCP with a 4-byte big-endian frame length and JSON payload. This is deliberately portable across Windows, Linux, and macOS. The wire layer is isolated in wire.rs so named pipes and Unix-domain sockets can be added without changing session logic.

The service writes session.json under the platform configuration directory. It contains the IPC endpoint, token, MCP endpoint, process id, and startup time. A later hardening pass should apply explicit Windows ACLs and Unix 0600 permissions to this discovery file.

## Failure policy

- RX ring overflow: old bytes are evicted and reported through available_from/rx_dropped.
- Terminal subscriber lag: broadcast lag is reported to the terminal; it does not block serial IO.
- Log queue overflow: log_dropped increments; serial IO continues.
- TX queue pressure: send waits for bounded queue capacity, providing backpressure to callers; success is acknowledged only after the serial writer completes the write.
- MCP read pressure: server-side max_read_bytes limits response size.
- Concurrent connect attempts: a per-session reservation prevents two open operations from racing; stale error/disconnected sessions can be replaced safely.
