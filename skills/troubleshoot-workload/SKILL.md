---
name: troubleshoot-workload
description: Structured, read-only triage of a failing Kubernetes workload (Deployment, StatefulSet, DaemonSet, Job or Pod). Use when pods are in CrashLoopBackOff, ImagePullBackOff or ErrImagePull, get OOMKilled, stay Pending or ContainerCreating, or fail liveness, readiness or startup probes, when a rollout is stuck, or when a Job keeps failing. Finds the root cause with evidence and proposes a fix without changing anything.
---

# Troubleshoot a failing workload

Find the root cause with read-only tools, then report it with evidence and a proposed fix.

**Don't change anything without telling the user.** No restart, delete, scale, rollback, update or `exec_pod` until the user has seen your findings and agreed to that exact action. If a tool is refused (namespace not allowed, action disabled, policy rejection), report the refusal; don't work around it.

## 1. Identify the workload

1. Get the namespace, the kind and the name. If the user only describes a symptom, find candidates with `list_deployments`, `list_statefulsets`, `list_daemonsets`, `list_jobs` or `list_pods` (a `field_selector` such as `status.phase=Pending` narrows the pods).
2. Read the workload: `get_deployment` (it includes the pods), `get_statefulset`, `get_daemonset` or `get_job`. Note the desired, ready and available replicas, the conditions, and each container's image.
3. List its pods with `list_pods` and a `label_selector` built from the workload's selector (for a Job, `job-name=<job>`). Pick the pods that aren't ready, keep restarting, or aren't running.

## 2. Collect evidence for one failing pod

1. `get_pod`: phase, conditions, each container's state and reason, restart count, and whether it was OOM-killed.
2. `get_events` with `resource_name` set to the pod, then to the workload. For a Deployment, also check its newest ReplicaSet (`list_replicasets`). Warning events usually name the cause.
3. `get_pod_logs` for the failing container (`container` in a multi-container pod, `tail_lines` to keep it short). For a container that restarted, also read the crashed instance with `previous: true`: the current one may have only just started.
4. For the full spec and status (probe settings, resource requests and limits, `lastState.terminated.exitCode`, init containers, volumes), use `get_resource_json` with `api_version: v1` and `kind: Pod`.

## 3. Match the symptom

| Symptom | Read next |
|---|---|
| `CrashLoopBackOff`, `Error`, a non-zero exit code, `OOMKilled` | [Crashes and OOM kills](references/crashes.md) |
| A failed Job: `BackoffLimitExceeded`, `DeadlineExceeded` | [Crashes and OOM kills](references/crashes.md), section Jobs |
| `ImagePullBackOff`, `ErrImagePull`, `InvalidImageName` | [Image pulls](references/image-pull.md) |
| `Pending`, `ContainerCreating`, `Init:` states, fewer pods than desired | [Scheduling, quotas and volumes](references/pending.md) |
| `Unhealthy` events, Running but not ready, restarts without a crash in the logs | [Probe failures](references/probes.md) |
| A stuck rollout, `ProgressDeadlineExceeded` | `get_deployment_history` to compare the new revision with the last good one, then triage a pod of the new revision as above |

## 4. Check the node and the namespace

When the evidence points outside the container (evictions, Pending pods, pressure, quota errors):

- `get_node` for the pod's node: the Ready condition, memory, disk or PID pressure, taints, allocatable resources. `get_node_metrics` shows current node usage.
- `get_metrics` with the workload's `label_selector` for pod CPU and memory usage. Check actual usage before you recommend higher limits.
- `list_resourcequotas` and `list_limitranges` in the namespace: quota used against the hard limits, and default or maximum requests.

## Stop conditions

Stop and report when:

- you have a root cause backed by evidence: an event, a log line, an exit code or a status field;
- the next step would change something (restart, rollback, scale, edit, delete, exec): propose it and wait for the user;
- you need something you can't see: Secret values (they're redacted), application internals, or a namespace outside the allowlist;
- the pod, workload, node and namespace checks turn up nothing: report what you ruled out and what to look at next.

Don't repeat a check that already gave its answer, and don't poll pods for more than a few minutes.

## Report

- **What's failing:** kind and name, namespace, the symptom, since when.
- **Root cause:** one or two sentences.
- **Evidence:** the events, log lines or status fields, quoted briefly.
- **Proposed fix:** the exact change and the tool that would make it (for example `update_deployment` with a corrected `image`). Not applied.
- **Ruled out:** what you checked that was fine.
