# Scheduling, quotas and volumes

## Pending: not scheduled

The pod has no node. Its `FailedScheduling` event (`get_events` with `resource_name` set to the pod) says why:

- `Insufficient cpu` or `Insufficient memory`: no node has room for the pod's requests. Compare the requests (`get_resource_json`) with what the nodes can allocate (`get_node`) and use (`get_node_metrics`). The fix is smaller requests, freed capacity, or more nodes.
- `didn't match Pod's node affinity/selector`: no node has the labels the pod's node selector or affinity asks for. Compare with the node labels (`list_nodes`, `get_node`).
- `had untolerated taint`: the nodes are tainted and the pod has no matching toleration.
- `unbound immediate PersistentVolumeClaims`: see Volumes below.
- `Too many pods`: the nodes are at their pod limit.
- Topology spread constraints or pod anti-affinity: not enough distinct nodes or zones.

With no event at all, check the scheduler the pod names, and whether higher-priority pods preempt it (`list_priorityclasses`).

## Fewer pods than desired, none pending

The controller can't create the pods. The `FailedCreate` events of the workload (or of a Deployment's ReplicaSet) say why:

- `exceeded quota`: `list_resourcequotas`, then `get_resourcequota` for used against hard limits. Where a quota covers CPU or memory, pods without requests are refused too; `list_limitranges` shows any defaults.
- `forbidden` from an admission webhook or Pod Security admission: the message names the rule.
- A StatefulSet with the default `OrderedReady` policy creates pods in order, so a pod that never becomes ready blocks every higher ordinal.

## ContainerCreating and init containers

- `FailedMount` or `FailedAttachVolume`: a ConfigMap, Secret or PVC the pod mounts is missing, or the volume can't attach to this node. Check the object the event names.
- `FailedCreatePodSandBox`: the node's container networking failed; other pods on that node show it too.
- `Init:` states: an init container is failing or waiting. Read its logs with `get_pod_logs`, with `container` set to the init container's name.

## Volumes

- `get_pvc`: a claim stuck in `Pending` has no matching volume and can't be provisioned. Check its storage class (`get_storageclass`), size and access mode, and its events.
- A `ReadWriteOnce` volume still attached to another node blocks a pod scheduled elsewhere (`Multi-Attach error`).
