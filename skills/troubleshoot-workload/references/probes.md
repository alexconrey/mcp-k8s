# Probe failures

Probe failures show as `Unhealthy` events (`get_events` with `resource_name` set to the pod) that name the probe and the result: an HTTP status, `connection refused`, or a timeout.

1. Get the probe settings from `get_resource_json` (the container's `livenessProbe`, `readinessProbe` and `startupProbe`): path, port, initial delay, period, timeout and failure threshold.
2. Compare them with the application:
   - `connection refused`: nothing listens on that port yet, or the application listens on another port or only on localhost. The logs (`get_pod_logs`) usually show the address it listens on.
   - HTTP 404 or 401: the wrong path, or an endpoint that needs authentication.
   - HTTP 500 or a timeout: the application is unhealthy or too slow. Check its logs and its dependencies.
3. What each probe does when it fails:
   - **Liveness** restarts the container (exit code 137 without an OOM kill). An application that's killed before it finishes starting needs a startup probe or a longer initial delay, not a weaker liveness probe.
   - **Readiness** takes the pod out of its Services: the pod is Running but not ready, and gets no traffic. Check `list_endpointslices` with `label_selector: kubernetes.io/service-name=<service>`.
   - **Startup** restarts the container until the startup probe passes; the other probes wait for it.
4. `port_forward_check` tells you whether a port on the pod accepts connections. The server counts it as an update, so ask the user before you run it.

Propose the fix as the exact probe change (for example `update_deployment` with `readiness_probe`). Don't apply it.
