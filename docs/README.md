# Documentation

| | |
|---|---|
| [How it works](how-it-works.md) | The problem, the model, the rules loadline follows, and why |
| [Deployment](deployment.md) | Wrapping a command, the SDK, sidecars; containers, Kubernetes, ECS, systemd |
| [Autoscaling](autoscaling.md) | The load factor, and scaling on it with HPA, KEDA and ECS |
| [Configuration](configuration.md) | Every option and environment variable |
| [Operations](operations.md) | Reading the status, "why did it do that", logs, signals, upgrades |
| [Limitations](limitations.md) | What it cannot see coming, what it does not handle, what is not built yet |
| [Node SDK](../sdk/node/README.md) | HTTP servers, consumers, pools, your own signals |
| [JVM SDK](../sdk/java/README.md) | Spring Boot with no code, servlet filter, thread pools, consumers, heap, garbage collection and thread signals |
| [SDK protocol](protocol.md) | Everything needed to write an SDK for another runtime |
| [Releasing](releasing.md) | How a release is made, the one-time setup, recovering from a failed one |
| [Listings](listings/README.md) | What each registry and marketplace shows, and the text and pictures for them |
| [Compliance](compliance/README.md) | Privacy, export, licensing, supply chain, accessibility |

Two consumers to run and watch, one bound by its event loop and one by CPU,
are in [`examples/consumers/`](../examples/consumers/README.md). Ready-made
deployment files are in [`deploy/`](../deploy). The pictures, with
text transcripts, are in [`assets/`](assets).
