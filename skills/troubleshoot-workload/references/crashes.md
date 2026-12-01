# Crashes and OOM kills

## CrashLoopBackOff

The container starts, exits, and the kubelet restarts it after a growing back-off.

1. Read the crashed instance: `get_pod_logs` with `previous: true`. The last lines usually show the error.
2. Read the exit code and reason from `get_resource_json` (the container status's `lastState.terminated`):
   - `1` or another application code: the application failed. Look for a stack trace, a missing setting, or a dependency it can't reach.
   - `126` or `127`: the command isn't executable or doesn't exist. Compare `command` and `args` with the image.
   - `137` with reason `OOMKilled`: see OOMKilled below. `137` without it: killed by a signal, often after failed liveness probes (see `references/probes.md`) or an eviction.
   - `143`: stopped with SIGTERM. The events say what stopped it.
   - `0`, yet restarting: the process finished, but a long-running server shouldn't exit. Check `command` and `args`.
3. Check what it reads at startup. A missing ConfigMap, Secret or key shows as `CreateContainerConfigError`, with an event that names it. Read the sources in its `env` and `env_from` with `get_configmap`; `get_secret` shows a Secret's keys, not its values, which is enough to spot a missing key.
4. If the logs blame a dependency (a database, another service, DNS), check that Service: `get_service`, and `list_endpointslices` with `label_selector: kubernetes.io/service-name=<service>`. No ready endpoints means the dependency's own pods aren't ready.
5. If it started failing after a change, `get_deployment_history` shows when the image changed. The previous revision is the rollback candidate: propose the rollback, don't run it.

## OOMKilled

The container went over its memory limit, or the node ran out of memory.

1. `get_pod` shows that it was OOM-killed. `get_resource_json` gives the container's `resources.limits.memory`.
2. Compare with real usage: `get_metrics` with the workload's `label_selector`. Usage that climbs to the limit means the limit is too low or memory leaks; a sudden spike points at a particular request or job.
3. Runtimes that size their heap from the machine (JVM, Node.js, .NET) need a heap setting below the limit, usually an environment variable.
4. If the node was under memory pressure (`get_node` conditions, evicted pods, `SystemOOM` events), the cause is node capacity, not this container.

Propose the fix with numbers: the observed peak, the current limit, and the new limit or setting.

## Jobs

1. `get_job`: active, succeeded and failed counts, the backoff limit, and the conditions (`BackoffLimitExceeded`, `DeadlineExceeded`).
2. Each retry runs in a new pod. List them with `list_pods` and `label_selector: job-name=<job>`, and read the logs of the failed ones with `get_pod_logs`; `get_build_logs` with `job_name` reads a Job's pod logs directly.
3. `DeadlineExceeded` means the active deadline ran out: the work is slow or stuck rather than failing.
4. For a Job created by a CronJob, `get_cronjob` shows the schedule, the last schedule time and the active Jobs.
