# Image pulls

`ErrImagePull` is the first failed pull; `ImagePullBackOff` means the kubelet is waiting before it tries again.

1. Read the pull error in the pod's events (`get_events` with `resource_name` set to the pod). The message tells you which case it is:
   - `not found` or `manifest unknown`: the repository or the tag doesn't exist. Compare the image in `get_pod` with the one the user expects; look for typos, and for tags that were never pushed or were deleted.
   - `unauthorized`, `denied` or `authentication required`: the registry needs credentials. Check the pull Secrets on the pod (`imagePullSecrets` in `get_resource_json`) and on its service account (`get_serviceaccount`), and that each Secret exists in the namespace (`get_secret` shows its type and keys, not its values).
   - `no such host`, `i/o timeout` or `connection refused`: the node can't reach the registry. That's a network, DNS or proxy problem outside the workload.
   - `toomanyrequests`: the registry is rate-limiting pulls.
   - `InvalidImageName`: the image reference is malformed.
2. If only some pods fail, compare their nodes (`get_pod` shows the node). A problem on one node (DNS, egress, a full disk) only affects the pods there.
3. The fix is usually the image reference (`update_deployment` with the corrected `image`) or a pull Secret. Propose it; don't apply it.
