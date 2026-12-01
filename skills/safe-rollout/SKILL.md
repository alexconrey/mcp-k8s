---
name: safe-rollout
description: Roll out a change to a running Deployment, StatefulSet or DaemonSet safely, such as a new image tag, environment variables, ConfigMap or Secret data, resources or probes, with a pre-flight check, a watched rollout, verification and a rollback plan. Use when the user asks to deploy or release a new version, bump an image, change the configuration of a running workload, or roll back a bad release.
---

# Safe rollout

Change one running workload with a recorded way back, watch the rollout, verify the result, and roll back if it fails.

## Rules

- **Don't change anything without telling the user.** Before any write, state the workload, the namespace, the field, its current and new value, and the rollback plan, and wait for a go-ahead.
- One change per rollout. Don't combine an image bump with configuration changes.
- Use the typed tools: `update_deployment`, `update_statefulset`, `update_daemonset`, `update_configmap`, `update_secret`. Use `apply_manifest` only if the user explicitly asks for a raw manifest to be applied.
- If the server rejects a change (workload policy, permissions, namespace allowlist), stop and report its message. Don't work around it.
- Start from a healthy workload. If it's already failing, use the troubleshoot-workload skill first.

## 1. Pre-flight (read-only)

1. Read the workload with `get_deployment`, `get_statefulset` or `get_daemonset`. Record the desired, ready, updated and available replicas, each container's image, the update strategy and the probes. Every replica should be ready.
2. Record the way back:
   - Deployment: `get_deployment_history` lists the revisions with their images. Note the current revision number and image.
   - StatefulSet or DaemonSet: there's no rollback tool. Note the current value of every field you'll change, to restore it with the same update tool.
   - ConfigMap: note the current data (`get_configmap`). Secret values are redacted, so before changing a Secret, make sure the user can restore the old values.
3. Check availability and capacity:
   - Replicas: a single replica, the `Recreate` strategy, or `max_unavailable` equal to the replica count means downtime during the rollout. A rolling update with `max_surge` 1 and `max_unavailable` 0 keeps every current pod until its replacement is ready, but needs room for one more pod.
   - Disruption budgets: `list_pdbs`. A budget doesn't block a rolling update, but it says how many pods must stay available: keep `max_unavailable` within it.
   - Autoscaling: `list_hpas`. If a HorizontalPodAutoscaler targets the workload, leave `replicas` alone.
   - Quota: `list_resourcequotas`, if surge pods or larger requests could exceed it.
4. Tell the user the plan (the change, the rollout strategy, the way back) and wait for a go-ahead.

## 2. Apply

- Image: `update_deployment` (or `update_statefulset`, `update_daemonset`) with `image`, and `container` when the pod has more than one container.
- Environment, resources or probes: the same tool with only the fields that change (`env`, `resources`, `readiness_probe`, ...).
- Rollout settings, if the plan changes them: `strategy` with `max_surge` and `max_unavailable` for a Deployment, `update_strategy` for a StatefulSet or DaemonSet.
- ConfigMap or Secret data: `update_configmap` or `update_secret`. Running pods don't see new environment variables or `subPath` files until they restart, so plan the restart (`restart_deployment` for a Deployment) as part of the change. Mounted files update on their own after a delay.
- A StatefulSet canary: set `update_strategy` with `partition` to the replica count minus one, so only the highest ordinal updates. Lower it once that pod is verified.

## 3. Watch

Check every 10 to 30 seconds until the rollout completes or fails:

- `get_deployment` (or `get_statefulset`, `get_daemonset`): updated, ready and available replicas equal to the desired count, and no `ProgressDeadlineExceeded` condition. `watch_resource` with `api_version: apps/v1` and the kind streams changes for up to 30 seconds.
- `list_pods` with the workload's `label_selector`: new pods Running and ready, restart counts not rising.
- `get_events` for the workload and its pods: no `FailedCreate`, `FailedScheduling`, `BackOff` or `Unhealthy` warnings.

A StatefulSet replaces one pod at a time, from the highest ordinal down. With the `OnDelete` strategy nothing happens until pods are deleted: tell the user rather than deleting them yourself.

Give up after the progress deadline (`progress_deadline_seconds`, 600 seconds by default) or about 10 minutes.

## 4. Verify

- `get_pod_logs` of a new pod: a clean start, no errors.
- Traffic: the Service's endpoints include the new pods (`list_endpointslices` with `label_selector: kubernetes.io/service-name=<service>`).
- `get_metrics`: CPU and memory in line with the old pods.
- Ask the user to confirm that the application works; they know its checks.

## 5. Roll back on failure

A rollout has failed when new pods crash or never become ready, warning events keep coming, the progress deadline passes, or the user reports a problem.

1. Tell the user what failed, with the evidence, and roll back as agreed in the plan. If they didn't agree to a rollback, ask first.
   - Deployment: `rollback_deployment` with the `revision` you recorded.
   - StatefulSet or DaemonSet: the same update tool with the recorded previous values.
   - ConfigMap or Secret: restore the previous data, then restart the pods as in step 2.
2. Watch and verify again, as in steps 3 and 4. A rollback gets a new revision number, so check that the image matches the one you recorded.
3. Report what changed, what failed and the current state. Don't retry the rollout without the user.
