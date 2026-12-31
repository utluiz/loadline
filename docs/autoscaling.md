# Autoscaling on the load factor

Autoscaling on CPU needs a threshold, and the right threshold is different
for every service: 40% for one that falls over at 55%, 80% for one that is
happy at 90%. Somebody has to find those numbers and keep them current.

loadline measures each node's capacity directly, so it can report something
better: the **load factor**, demand over measured capacity.

| Load factor | Means |
|---|---|
| 0.3 | 30% of what this node can take |
| 1.0 | full |
| 2.0 | twice as much work is arriving as the node can take; the excess is being turned away |

A target of 0.7 means "keep the nodes 70% full" for every service, with no
per-service tuning. And because it goes above 1 in proportion to the excess,
the autoscaler knows not only that it must add capacity but how much: at 2.0
on a target of 0.7, it needs about three times the nodes.

Two things to know:

- **Before a node has ever been limited** its capacity is not known yet, and
  the load factor reports how close its resources are to their targets
  instead (CPU, memory, event loop, heap). It becomes demand over capacity
  the first time the node reaches its line.
- **It is smoothed** over about five seconds, so it does not flap, and it
  lags by about that much.

## Where to read it

| | |
|---|---|
| Prometheus | `loadline_load_factor` on `/metrics` of the admin port |
| CloudWatch | `LoadFactor` in the `Loadline` namespace, dimension `Service` (`--emit emf`) |
| StatsD, Datadog | `loadline.load_factor` (`--emit statsd://HOST:PORT`) |
| JSON | `load_factor` in `/status` |
| Per response | `endpoint-load-metrics` header (`--load-header`) |

For services with several pools (an API and a queue consumer in one process),
the node's load factor is the highest of its pools; `loadline_pool_load_factor`
has each.

## Kubernetes: HorizontalPodAutoscaler

Scrape the pods ([`podmonitor.yaml`](../deploy/kubernetes/podmonitor.yaml), or
the annotations in the example Deployment), expose the metric through the
Prometheus adapter ([`prometheus-adapter.yaml`](../deploy/kubernetes/prometheus-adapter.yaml)),
and scale on it ([`hpa.yaml`](../deploy/kubernetes/hpa.yaml)):

```yaml
metrics:
  - type: Pods
    pods:
      metric:
        name: loadline_load_factor
      target:
        type: AverageValue
        averageValue: 700m
```

Because pods under loadline survive being overloaded, the autoscaler has time
to act: scale up without a stabilization window, and scale down slowly.

## Kubernetes: KEDA

[`keda.yaml`](../deploy/kubernetes/keda.yaml) does the same with a Prometheus
trigger and needs no adapter. Choose either this ScaledObject or the HPA
above for a given Deployment. Set the namespace in the query and check that
Prometheus returns one series per pod with the expected app and namespace
labels. The example PodMonitor copies the app label from each pod.

The query already averages across pods, so the trigger uses
[`metricType: Value`](https://keda.sh/docs/2.18/reference/scaledobject-spec/#triggers).
Four pods at 1.4 and a target of 0.7 call for eight pods, before scaling
policies take effect. A missing series set should raise a scaler error.

## ECS: target tracking

With `--emit emf` the metric is in CloudWatch. Register the service as a
scalable target and attach a target tracking policy on it
([`scaling-policy.json`](../deploy/ecs/scaling-policy.json)):

```bash
aws application-autoscaling put-scaling-policy \
  --service-namespace ecs --scalable-dimension ecs:service:DesiredCount \
  --resource-id service/my-cluster/orders \
  --policy-name loadline-load-factor --policy-type TargetTrackingScaling \
  --target-tracking-scaling-policy-configuration file://deploy/ecs/scaling-policy.json
```

## Queue consumers

For a consumer the question is usually not "how full are the nodes" but "are
we keeping up". loadline answers the first; the queue answers the second.
Scale on both: add nodes when the queue grows *and* the nodes are full. If the
queue grows while the load factor is low, more nodes will not help, because
the consumers are waiting on something else.

The SDK can publish the queue's depth next to loadline's own metrics:

```js
loadline.gauge('queue.depth', () => queue.approximateNumberOfMessages);
```

It appears as `loadline_gauge{name="queue.depth"}`.

## Other metrics worth graphing

| Metric | |
|---|---|
| `loadline_limit{pool}` | The concurrency limit; `-1` while there is none |
| `loadline_inflight{pool}` | Work in flight |
| `loadline_shed_rate{pool}` | Work turned away per second |
| `loadline_shed_total{pool}`, `loadline_admitted_total{pool}`, `loadline_completed_total{pool}` | Counters |
| `loadline_latency_ms{pool}`, `loadline_baseline_ms{pool}` | Current latency and what loadline considers normal |
| `loadline_throughput{pool}`, `loadline_capacity{pool}` | Completions per second, and the highest recently seen |
| `loadline_pressure` | The resource signal closest to its target; 1 is at the target |
| `loadline_cpu_utilization`, `loadline_memory_utilization` | Of what the service is allowed |
| `loadline_workers` | Worker processes that are ready |

An alert worth having: `loadline_shed_rate > 0` for longer than the
autoscaler needs to add capacity means the service is at its maximum size, or
the autoscaler is not working.
